//! Native Rust `omega-kernel sandbox` fleet and MCP gateway subcommands (`v5.0` Phase 3).

pub(crate) mod fleet;
pub(crate) mod mcp;

use anyhow::Result;
use serde_json::json;
use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cli::args::SandboxAction;

pub(crate) fn handle(action: &SandboxAction) -> Result<()> {
    match action {
        SandboxAction::Build {
            profile,
            image,
            docker_dir,
            dry_run,
        } => fleet::cmd_build(profile, image.as_deref(), docker_dir, *dry_run),
        SandboxAction::Up {
            profile,
            workers,
            start_port,
            image,
            memory,
            cpus,
            network,
            record_video,
            manifest,
            docker_dir,
            dry_run,
        } => fleet::cmd_up(
            profile,
            *workers,
            *start_port,
            image.as_deref(),
            memory,
            cpus,
            network,
            *record_video,
            manifest,
            docker_dir,
            *dry_run,
        ),
        SandboxAction::Status { manifest, dry_run } => fleet::cmd_status(manifest, *dry_run),
        SandboxAction::Down { manifest, dry_run } => fleet::cmd_down(manifest, *dry_run),
        SandboxAction::Run {
            profile,
            tasks_json,
            workers,
            image,
            memory,
            cpus,
            record_video,
            docker_dir,
            dry_run,
        } => fleet::cmd_run(
            profile,
            tasks_json.as_deref(),
            *workers,
            image.as_deref(),
            memory,
            cpus,
            *record_video,
            docker_dir,
            *dry_run,
        ),
        SandboxAction::Mcp {
            serve_stdio,
            list_tools,
            run_preset,
            container,
            provider,
            artifacts_dir,
            videos_dir,
            audit_log,
            kill_switch,
            require_hitl_token,
            dry_run,
        } => {
            if *list_tools {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "protocol": mcp::MCP_PROTOCOL_VERSION,
                        "tools": mcp::mcp_tools_catalog(),
                    }))?
                );
                return Ok(());
            }
            let cfg = mcp::SandboxMcpConfig {
                artifacts_dir: artifacts_dir.clone(),
                videos_dir: videos_dir.clone(),
                audit_log: audit_log.clone(),
                kill_switch_path: kill_switch
                    .clone()
                    .or_else(|| std::env::var_os("OMEGA_KILL_SWITCH_FILE").map(Into::into)),
                require_hitl_token: *require_hitl_token,
                ..Default::default()
            };
            if *serve_stdio {
                let mut gateway = mcp::SandboxMcpGateway::new(cfg);
                let stdin = io::stdin();
                let stdout = io::stdout();
                return gateway.serve_stdio(stdin.lock(), stdout.lock());
            }
            if let Some(preset) = run_preset.as_deref() {
                let res = mcp::tool_sandbox_run_engineering_task(
                    preset,
                    container.as_deref(),
                    provider,
                    &cfg.artifacts_dir,
                    *dry_run,
                )?;
                println!("{}", serde_json::to_string_pretty(&res)?);
                if !res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                    anyhow::bail!("sandbox engineering preset '{preset}' failed");
                }
                return Ok(());
            }
            println!("{}", serde_json::to_string_pretty(&mcp::summary_json())?);
            Ok(())
        }
        SandboxAction::Console {
            dir,
            state_dir,
            kill_switch,
            manifest,
            bind,
            port,
            repo_root,
            dry_run,
        } => {
            let cwd = env::current_dir().ok();
            let exe = env::current_exe().ok();
            let script = find_console_script(repo_root.as_deref(), cwd.as_deref(), exe.as_deref())?;
            let python = crate::cli::panel::detect_python_binary().map_err(anyhow::Error::msg)?;
            let mut cmd = Command::new(&python);
            cmd.arg(&script)
                .arg("--dir")
                .arg(dir)
                .arg("--state-dir")
                .arg(state_dir)
                .arg("--manifest")
                .arg(manifest)
                .arg("--bind")
                .arg(bind)
                .arg("--port")
                .arg(port.to_string());
            if let Some(ks) = kill_switch {
                cmd.arg("--kill-switch").arg(ks);
            }
            if *dry_run {
                cmd.arg("--dry-run");
            }
            let status = cmd
                .status()
                .map_err(|err| anyhow::anyhow!("failed to launch '{python}': {err}"))?;
            if !status.success() {
                anyhow::bail!("Tailscale console exited with status {status}");
            }
            Ok(())
        }
    }
}

fn find_console_script(
    explicit_repo_root: Option<&Path>,
    cwd: Option<&Path>,
    exe_path: Option<&Path>,
) -> Result<PathBuf> {
    const REL: &str = "scripts/omega-sandbox-preview.py";
    if let Some(root) = explicit_repo_root {
        let candidate = root.join(REL);
        if candidate.is_file() {
            return Ok(candidate);
        }
        anyhow::bail!(
            "Tailscale console script not found under --repo-root '{}': expected '{}'",
            root.display(),
            candidate.display()
        );
    }
    if let Ok(env_root) = env::var("OMEGA_REPO_ROOT") {
        let root = PathBuf::from(env_root.trim());
        if !root.as_os_str().is_empty() {
            let candidate = root.join(REL);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    for start in [cwd, exe_path.and_then(Path::parent)].into_iter().flatten() {
        for ancestor in start.ancestors() {
            let candidate = ancestor.join(REL);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    anyhow::bail!("could not locate '{REL}'; run inside an omega-cognitive-kernel checkout or pass --repo-root <PATH>")
}
