use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

/// Structured output emitted by `omega-kernel init --os-profile ubuntu`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct InitProfileReport {
    pub(crate) os_profile: String,
    pub(crate) state_dir: String,
    pub(crate) out_dir: String,
    pub(crate) service_user: String,
    pub(crate) memory_max: String,
    pub(crate) cpu_quota: String,
    pub(crate) created_files: Vec<String>,
    pub(crate) permission_checks: Vec<DirPermissionCheck>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DirPermissionCheck {
    pub(crate) path: String,
    pub(crate) exists: bool,
    pub(crate) mode_octal: Option<String>,
    pub(crate) private_ok: bool,
}

pub(crate) struct InitOptions<'a> {
    pub(crate) os_profile: &'a str,
    pub(crate) state_dir: &'a Path,
    pub(crate) out_dir: &'a Path,
    pub(crate) service_user: &'a str,
    pub(crate) memory_max: &'a str,
    pub(crate) cpu_quota: &'a str,
    pub(crate) force: bool,
}

pub(crate) fn render_systemd_unit(
    state_dir: &Path,
    config_path: &Path,
    service_user: &str,
    memory_max: &str,
    cpu_quota: &str,
) -> String {
    let state_str = state_dir.display();
    let cfg_str = config_path.display();
    format!(
        r#"[Unit]
Description=Omega Cognitive Kernel — Autonomous Agent Runtime Daemon
Documentation=https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/blob/main/docs/AGENT_RUNTIME.md
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User={service_user}
Group={service_user}
WorkingDirectory={state_str}
Environment=RUST_LOG=info
EnvironmentFile=-/etc/omega-runtime/omega.env
ExecStart=/usr/local/bin/omega-kernel daemon --config {cfg_str} --state-dir {state_str} --foreground --encrypt-state
Restart=on-failure
RestartSec=5s
TimeoutStopSec=30s

# Cgroups v2 hard resource ceilings
MemoryAccounting=yes
MemoryMax={memory_max}
CPUAccounting=yes
CPUQuota={cpu_quota}
TasksAccounting=yes
TasksMax=128

# Kernel & filesystem sandboxing (least privilege)
NoNewPrivileges=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectSystem=strict
ProtectHome=read-only
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
ProtectClock=yes
LockPersonality=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
CapabilityBoundingSet=
AmbientCapabilities=
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
UMask=0077
ReadWritePaths={state_str}

[Install]
WantedBy=multi-user.target
"#
    )
}

fn render_starter_runtime_toml(state_dir: &Path) -> String {
    format!(
        r#"# Omega Agent Runtime — Ubuntu OS Profile Starter Configuration
state_dir = "{}"
heartbeat_interval_secs = 60
max_concurrent_tasks = 2

[budget]
max_steps = 12
max_tokens = 32000
wall_clock_timeout_ms = 120000
"#,
        state_dir.display()
    )
}

fn render_ubuntu_install_script(state_dir: &Path, service_user: &str) -> String {
    let state_str = state_dir.display();
    format!(
        r#"#!/usr/bin/env bash
set -euo pipefail

# One-shot Ubuntu/Linux installer for Omega Agent Runtime (systemd + Cgroups v2)
SCRIPT_DIR="$(cd "$(dirname "${{BASH_SOURCE[0]}}")" && pwd)"
cd "$SCRIPT_DIR"

if [[ $EUID -ne 0 ]]; then
  echo "Please run as root (e.g. sudo ./install-ubuntu.sh)" >&2
  exit 1
fi

if ! id -u "{service_user}" >/dev/null 2>&1; then
  useradd --system --no-create-home --shell /usr/sbin/nologin "{service_user}"
fi

install -d -m 0700 -o "{service_user}" -g "{service_user}" "{state_str}" "{state_str}/memory" "{state_str}/audit"
install -d -m 0750 -o root -g "{service_user}" /etc/omega-runtime
install -m 0640 -o root -g "{service_user}" omega-runtime.toml /etc/omega-runtime/omega-runtime.toml
if [[ ! -s /etc/omega-runtime/omega.env ]]; then
  umask 0177
  if command -v openssl >/dev/null 2>&1; then
    STATE_KEY="$(openssl rand -hex 32)"
  else
    STATE_KEY="$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')"
  fi
  printf 'OMEGA_STATE_KEY=%s\n' "$STATE_KEY" > /etc/omega-runtime/omega.env
  chown root:"{service_user}" /etc/omega-runtime/omega.env
  chmod 0640 /etc/omega-runtime/omega.env
fi
if ! su -s /bin/sh "{service_user}" -c "test -x '{state_str}'" >/dev/null 2>&1; then
  echo "Error: service user '{service_user}' cannot traverse '{state_str}' (check parent dir permissions, e.g. /home/* 0750, or re-run init with --state-dir /var/lib/omega-runtime or --service-user $USER)." >&2
  exit 1
fi
install -m 0644 omega-daemon.service /etc/systemd/system/omega-daemon.service

systemctl daemon-reload
systemctl enable --now omega-daemon.service
systemctl status --no-pager omega-daemon.service
"#
    )
}

fn inspect_dir_permissions(path: &Path) -> DirPermissionCheck {
    let exists = path.exists();
    #[cfg(unix)]
    let (mode_octal, private_ok) = if let Ok(meta) = fs::metadata(path) {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        // Private if group/other have zero permissions (0o700 or stricter)
        (Some(format!("{mode:04o}")), (mode & 0o077) == 0)
    } else {
        (None, false)
    };
    #[cfg(not(unix))]
    let (mode_octal, private_ok) = (None, exists);

    DirPermissionCheck {
        path: path.display().to_string(),
        exists,
        mode_octal,
        private_ok,
    }
}

fn write_scaffold_file(path: &Path, content: &str, force: bool) -> Result<()> {
    if path.exists() && !force {
        return Err(anyhow!(
            "refusing to overwrite existing file {} (pass --force to replace)",
            path.display()
        ));
    }
    fs::write(path, content).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

pub(crate) fn run_init_profile(opts: &InitOptions<'_>) -> Result<InitProfileReport> {
    let profile = opts.os_profile.trim().to_ascii_lowercase();
    if profile != "ubuntu" && profile != "linux" {
        return Err(anyhow!(
            "unsupported --os-profile '{}'; currently supported: ubuntu, linux",
            opts.os_profile
        ));
    }
    if opts.service_user.trim().is_empty() {
        return Err(anyhow!("--service-user must not be empty"));
    }

    let dirs = [
        opts.state_dir.to_path_buf(),
        opts.state_dir.join("memory"),
        opts.state_dir.join("audit"),
    ];
    for dir in &dirs {
        fs::create_dir_all(dir)
            .with_context(|| format!("failed to create private directory {}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                .with_context(|| format!("failed to set 0700 permissions on {}", dir.display()))?;
        }
    }
    fs::create_dir_all(opts.out_dir).with_context(|| {
        format!(
            "failed to create output directory {}",
            opts.out_dir.display()
        )
    })?;

    let config_path = opts.out_dir.join("omega-runtime.toml");
    let service_path = opts.out_dir.join("omega-daemon.service");
    let script_path = opts.out_dir.join("install-ubuntu.sh");

    let starter_cfg = render_starter_runtime_toml(opts.state_dir);
    let unit_text = render_systemd_unit(
        opts.state_dir,
        Path::new("/etc/omega-runtime/omega-runtime.toml"),
        opts.service_user,
        opts.memory_max,
        opts.cpu_quota,
    );
    let install_script = render_ubuntu_install_script(opts.state_dir, opts.service_user);

    write_scaffold_file(&config_path, &starter_cfg, opts.force)?;
    write_scaffold_file(&service_path, &unit_text, opts.force)?;
    write_scaffold_file(&script_path, &install_script, opts.force)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).with_context(
            || {
                format!(
                    "failed to set executable permissions on {}",
                    script_path.display()
                )
            },
        )?;
    }

    let permission_checks = dirs.iter().map(|d| inspect_dir_permissions(d)).collect();
    let created_files: Vec<String> = [config_path, service_path, script_path]
        .into_iter()
        .map(|p: PathBuf| p.display().to_string())
        .collect();

    Ok(InitProfileReport {
        os_profile: profile,
        state_dir: opts.state_dir.display().to_string(),
        out_dir: opts.out_dir.display().to_string(),
        service_user: opts.service_user.to_string(),
        memory_max: opts.memory_max.to_string(),
        cpu_quota: opts.cpu_quota.to_string(),
        created_files,
        permission_checks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_cognitive_kernel::new_uuid;

    #[test]
    fn ubuntu_init_profile_scaffolds_hardened_systemd_unit_and_checks_permissions() {
        let base = std::env::temp_dir().join(format!("omega_init_test_{}", new_uuid()));
        let state_dir = base.join("state");
        let out_dir = base.join("deploy");
        let _ = fs::remove_dir_all(&base);

        let report = run_init_profile(&InitOptions {
            os_profile: "ubuntu",
            state_dir: &state_dir,
            out_dir: &out_dir,
            service_user: "omega",
            memory_max: "512M",
            cpu_quota: "50%",
            force: false,
        })
        .expect("init ubuntu profile");

        assert_eq!(report.os_profile, "ubuntu");
        assert_eq!(report.created_files.len(), 3);
        assert!(report
            .permission_checks
            .iter()
            .all(|c| c.exists && c.private_ok));

        let unit = fs::read_to_string(out_dir.join("omega-daemon.service")).expect("read unit");
        assert!(unit.contains("MemoryMax=512M"));
        assert!(unit.contains("CPUQuota=50%"));
        assert!(unit.contains("ProtectSystem=strict"));
        assert!(unit.contains("PrivateTmp=yes"));
        assert!(unit.contains("NoNewPrivileges=yes"));
        assert!(unit.contains(&format!("ReadWritePaths={}", state_dir.display())));
        let script = fs::read_to_string(out_dir.join("install-ubuntu.sh")).expect("read script");
        assert!(script.contains("BASH_SOURCE[0]"));
        assert!(script.contains("/etc/omega-runtime/omega.env"));
        assert!(script.contains("OMEGA_STATE_KEY="));
        assert!(script.contains("chmod 0640 /etc/omega-runtime/omega.env"));
        assert!(script.contains("test -x"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(out_dir.join("install-ubuntu.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o755);
        }

        // Second run without --force refuses to overwrite
        assert!(run_init_profile(&InitOptions {
            os_profile: "ubuntu",
            state_dir: &state_dir,
            out_dir: &out_dir,
            service_user: "omega",
            memory_max: "512M",
            cpu_quota: "50%",
            force: false,
        })
        .is_err());

        // With --force succeeds
        run_init_profile(&InitOptions {
            os_profile: "ubuntu",
            state_dir: &state_dir,
            out_dir: &out_dir,
            service_user: "omega",
            memory_max: "1G",
            cpu_quota: "75%",
            force: true,
        })
        .expect("force overwrite");

        let _ = fs::remove_dir_all(&base);
    }
}
