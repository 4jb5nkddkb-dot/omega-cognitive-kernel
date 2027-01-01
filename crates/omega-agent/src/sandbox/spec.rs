//! Command-specification builders, OS/container isolation profiles, and bounded stream draining.

use super::{
    validate_docker_image_name, CommandSandbox, SandboxBackendKind, SandboxedCommandSpec,
    MAX_SANDBOX_STREAM_BYTES,
};
use omega_core::{OmegaError, Result};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static DOCKER_NAME_SEQ: AtomicU64 = AtomicU64::new(1);

struct ToolchainMounts {
    ro_binds: Vec<String>,
    path: String,
    env: Vec<(String, String)>,
}

fn default_sandbox_roots() -> [&'static str; 8] {
    [
        "/usr",
        "/lib",
        "/lib64",
        "/bin",
        "/sbin",
        "/etc/alternatives",
        "/etc/ssl",
        "/etc/ld.so.cache",
    ]
}

fn path_is_under_default_roots(path: &Path) -> bool {
    default_sandbox_roots()
        .iter()
        .any(|root| path.starts_with(root))
}

fn resolve_host_program(program: &str) -> Option<PathBuf> {
    let candidate = Path::new(program);
    if candidate.is_absolute() || program.contains('/') {
        return candidate.exists().then(|| candidate.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let full = dir.join(program);
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

fn push_bind(binds: &mut Vec<String>, path: &Path) {
    if !path.exists() || path_is_under_default_roots(path) {
        return;
    }
    let text = path.to_string_lossy().into_owned();
    if text == "/" || text.is_empty() {
        return;
    }
    if !binds.iter().any(|existing| existing == &text) {
        binds.push(text);
    }
}

fn toolchain_mounts(program: &str) -> ToolchainMounts {
    let mut ro_binds = Vec::new();
    let mut extra_path = Vec::new();
    let mut env = Vec::new();
    let name = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program);

    if let Some(found) = resolve_host_program(program) {
        let real = std::fs::canonicalize(&found).unwrap_or(found.clone());
        if let Some(dir) = found.parent() {
            if !path_is_under_default_roots(dir) {
                push_bind(&mut ro_binds, dir);
                extra_path.push(dir.to_string_lossy().into_owned());
            }
        }
        if let Some(dir) = real.parent() {
            if !path_is_under_default_roots(dir) {
                push_bind(&mut ro_binds, dir);
                let dir_text = dir.to_string_lossy().into_owned();
                if !extra_path.iter().any(|existing| existing == &dir_text) {
                    extra_path.push(dir_text);
                }
            }
        }
    }

    if matches!(name, "cargo" | "rustc" | "rustdoc") {
        let cargo_home = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")));
        let rustup_home = std::env::var_os("RUSTUP_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".rustup")));
        if let Some(cargo_home) = cargo_home {
            let bin = cargo_home.join("bin");
            push_bind(&mut ro_binds, &bin);
            if bin.is_dir() && !path_is_under_default_roots(&bin) {
                let text = bin.to_string_lossy().into_owned();
                if !extra_path.iter().any(|existing| existing == &text) {
                    extra_path.push(text);
                }
            }
            if cargo_home.is_dir() {
                env.push((
                    "CARGO_HOME".into(),
                    cargo_home.to_string_lossy().into_owned(),
                ));
            }
        }
        if let Some(rustup_home) = rustup_home {
            let toolchains = rustup_home.join("toolchains");
            push_bind(&mut ro_binds, &toolchains);
            if rustup_home.join("settings.toml").is_file() {
                push_bind(&mut ro_binds, &rustup_home.join("settings.toml"));
            }
            if rustup_home.is_dir() {
                env.push((
                    "RUSTUP_HOME".into(),
                    rustup_home.to_string_lossy().into_owned(),
                ));
            }
        }
    }

    let mut path = String::from("/usr/local/bin:/usr/bin:/bin");
    for dir in extra_path {
        path.push(':');
        path.push_str(&dir);
    }
    ToolchainMounts {
        ro_binds,
        path,
        env,
    }
}

impl CommandSandbox {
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
            SandboxBackendKind::Host => {
                if !matches!(
                    self.config.mode,
                    super::SandboxMode::Host | super::SandboxMode::Auto
                ) {
                    return Err(super::no_hard_sandbox_error());
                }
                Ok(SandboxedCommandSpec {
                    program: program.to_string(),
                    args: args.to_vec(),
                    cwd: Some(workspace.to_path_buf()),
                    clear_env: false,
                    env: Vec::new(),
                    docker_container_name: None,
                })
            }
            SandboxBackendKind::Bubblewrap => self.build_bwrap_spec(workspace, program, args, None),
            SandboxBackendKind::Seatbelt => self.build_seatbelt_spec(workspace, program, args),
            SandboxBackendKind::Docker => self.build_docker_spec(workspace, program, args),
        }
    }

    pub(super) fn build_bwrap_spec(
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

        let toolchain = toolchain_mounts(program);
        for root in &toolchain.ro_binds {
            bwrap_args.push("--ro-bind".into());
            bwrap_args.push(root.clone());
            bwrap_args.push(root.clone());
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
                &toolchain.path,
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
            ]
            .into_iter()
            .map(String::from),
        );
        for (key, value) in &toolchain.env {
            bwrap_args.push("--setenv".into());
            bwrap_args.push(key.clone());
            bwrap_args.push(value.clone());
        }
        bwrap_args.extend(["--"].into_iter().map(String::from));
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
            let canonical_home = std::fs::canonicalize(home_path).ok();
            let mut home_roots = Vec::new();
            if let Ok(safe_home) = validate_seatbelt_path(home_path) {
                home_roots.push(safe_home.to_string());
            }
            if let Some(ref ch) = canonical_home {
                if let Ok(safe_ch) = validate_seatbelt_path(ch) {
                    if !home_roots.iter().any(|r| r == safe_ch) {
                        home_roots.push(safe_ch.to_string());
                    }
                }
            }
            for safe_home in &home_roots {
                for secret_rel in [".ssh", ".aws", ".gnupg", ".kube", ".config/gh", ".netrc"] {
                    profile.push_str(&format!(
                        "(deny file-read* (subpath \"{safe_home}/{secret_rel}\"))\n"
                    ));
                }
            }
        }

        let canonical_ws_buf = std::fs::canonicalize(workspace).ok();
        let canonical_ws = canonical_ws_buf
            .as_deref()
            .and_then(|p| validate_seatbelt_path(p).ok())
            .filter(|c| *c != ws);

        profile.push_str(&format!("(allow file-write*\n  (subpath \"{ws}\")\n"));
        if let Some(cws) = canonical_ws {
            profile.push_str(&format!("  (subpath \"{cws}\")\n"));
        }
        profile.push_str(
            "  (subpath \"/tmp\")\n  (subpath \"/private/tmp\")\n  (literal \"/dev/null\"))\n",
        );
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
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let Ok(meta) = std::fs::metadata(workspace) {
                docker_args.push("--user".into());
                docker_args.push(format!("{}:{}", meta.uid(), meta.gid()));
            }
        }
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

pub(super) fn validate_seatbelt_path(path: &Path) -> Result<&str> {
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

pub(super) fn read_capped_stream<R: Read>(pipe: Option<R>) -> String {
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

pub(super) fn truncate_tail(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut start = s.len().saturating_sub(max_bytes);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}
