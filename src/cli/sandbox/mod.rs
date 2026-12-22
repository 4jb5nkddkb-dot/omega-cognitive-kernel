//! Native Rust `omega-kernel sandbox` fleet, MCP gateway, and embedded Tailscale mobile console (`v5.0.1`).

pub(crate) mod console;
pub(crate) mod fleet;
pub(crate) mod mcp;

use anyhow::Result;
use serde_json::json;
use std::io;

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
            state_dir,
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
            let resolved_kill_switch = kill_switch
                .clone()
                .or_else(|| std::env::var_os("OMEGA_KILL_SWITCH_FILE").map(Into::into))
                .unwrap_or_else(|| state_dir.join("KILL_SWITCH"));
            let cfg = mcp::SandboxMcpConfig {
                artifacts_dir: artifacts_dir.clone(),
                videos_dir: videos_dir.clone(),
                state_dir: state_dir.clone(),
                audit_log: audit_log.clone(),
                kill_switch_path: Some(resolved_kill_switch.clone()),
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
                if !*dry_run && resolved_kill_switch.exists() {
                    anyhow::bail!(
                        "emergency kill switch active at {}; refusing sandbox preset '{preset}'",
                        resolved_kill_switch.display()
                    );
                }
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
            repo_root: _repo_root,
            dry_run,
        } => {
            let kill_switch_path = kill_switch
                .clone()
                .unwrap_or_else(|| state_dir.join("KILL_SWITCH"));
            console::run_console(console::ConsoleConfig {
                artifact_dir: dir.clone(),
                state_dir: state_dir.clone(),
                kill_switch_path,
                fleet_manifest: manifest.clone(),
                bind: bind.clone(),
                port: *port,
                dry_run: *dry_run,
            })
        }
    }
}
