use crate::cli::args::Cli;
use omega_cognitive_kernel::adaptive::AdaptiveV1EvalReport;
use omega_cognitive_kernel::api::Kernel;
use omega_cognitive_kernel::audit::AuditLog;
use omega_cognitive_kernel::config::{InterventionPolicy, KernelConfig};
#[cfg(feature = "toml")]
use omega_cognitive_kernel::config_toml;
#[cfg(feature = "sqlite")]
use omega_cognitive_kernel::persist::SqliteStateStore;
use omega_cognitive_kernel::persist::{resolve_state_path, FileStateStore, StateStore};
use std::path::PathBuf;

pub(crate) fn state_path(cli: &Cli) -> Option<String> {
    cli.state.as_ref().map(|p| p.display().to_string())
}

pub(crate) fn load_intervention(cli: &Cli) -> InterventionPolicy {
    #[cfg(feature = "toml")]
    {
        if let Some(ref cfg_path) = cli.config {
            if let Ok(cfg) = config_toml::KernelConfig::load(cfg_path) {
                return cfg.intervention;
            }
        }
    }
    #[cfg(not(feature = "toml"))]
    let _ = cli;
    InterventionPolicy::default()
}
pub(crate) fn resolve_effective_config(cli: &Cli) -> anyhow::Result<KernelConfig> {
    #[allow(unused_mut)]
    let mut cfg = {
        #[cfg(feature = "toml")]
        {
            if let Some(ref cfg_path) = cli.config {
                config_toml::KernelConfig::load(cfg_path)?
            } else {
                KernelConfig::default()
            }
        }
        #[cfg(not(feature = "toml"))]
        {
            KernelConfig::default()
        }
    };
    if let Some(preset) = cli.preset {
        cfg = cfg.with_loop_preset(preset.into());
    }
    Ok(cfg)
}

pub(crate) fn sqlite_store_path(uri: &str) -> anyhow::Result<PathBuf> {
    let path = uri.strip_prefix("sqlite://").ok_or_else(|| {
        anyhow::anyhow!(
            "unsupported state store URI {uri:?}; use sqlite://<path> or omit --store for file storage"
        )
    })?;
    if path.is_empty() {
        anyhow::bail!("SQLite store path must not be empty; use sqlite://<path>");
    }
    Ok(PathBuf::from(path))
}

pub(crate) fn validate_store_option(cli: &Cli) -> anyhow::Result<()> {
    if let Some(store_uri) = cli.store.as_deref() {
        let _ = sqlite_store_path(store_uri)?;
        #[cfg(not(feature = "sqlite"))]
        anyhow::bail!(
            "SQLite state store requested, but this binary was built without the `sqlite` feature; rebuild with `--features sqlite`"
        );
    }
    Ok(())
}

pub(crate) fn open_kernel(cli: &Cli) -> anyhow::Result<Kernel> {
    if let Some(store_uri) = cli.store.as_deref() {
        let path = sqlite_store_path(store_uri)?;
        #[cfg(feature = "sqlite")]
        {
            let cfg = resolve_effective_config(cli)?;
            let store = SqliteStateStore::open(&path)?;
            let mut kernel = Kernel::open_with_store(Box::new(store))?;
            kernel.apply_config(&cfg);
            kernel.set_state_path(path);
            return Ok(kernel);
        }
        #[cfg(not(feature = "sqlite"))]
        {
            let _ = path;
            anyhow::bail!(
                "SQLite state store requested, but this binary was built without the `sqlite` feature; rebuild with `--features sqlite`"
            );
        }
    }

    #[cfg(feature = "toml")]
    if let Some(ref cfg_path) = cli.config {
        let mut cfg = config_toml::KernelConfig::load(cfg_path)?;
        if let Some(preset) = cli.preset {
            cfg = cfg.with_loop_preset(preset.into());
        }
        let state_path = cli
            .state
            .clone()
            .unwrap_or_else(|| cfg.resolved_state_path());
        let mut kernel = Kernel::open(Some(&state_path.to_string_lossy()))?;
        kernel.apply_config(&cfg);
        kernel.set_state_path(state_path);
        return Ok(kernel);
    }
    let mut kernel = Kernel::open(state_path(cli).as_deref())?;
    if let Some(preset) = cli.preset {
        let cfg = KernelConfig::default().with_loop_preset(preset.into());
        kernel.apply_config(&cfg);
    }
    Ok(kernel)
}

pub(crate) fn print_intervention_block(p: &InterventionPolicy) {
    let mode = match p.mode {
        omega_cognitive_kernel::InterventionMode::Exploration => "exploration",
        omega_cognitive_kernel::InterventionMode::Strict => "strict",
    };
    let max = match p.max_level {
        omega_cognitive_kernel::InterventionLevel::Silent => "silent",
        omega_cognitive_kernel::InterventionLevel::InFrame => "in_frame",
        omega_cognitive_kernel::InterventionLevel::SuggestAlternative => "suggest_alternative",
        omega_cognitive_kernel::InterventionLevel::RefuseToDecide => "refuse_to_decide",
    };
    let eff = match p.effective_max_level() {
        omega_cognitive_kernel::InterventionLevel::Silent => "silent",
        omega_cognitive_kernel::InterventionLevel::InFrame => "in_frame",
        omega_cognitive_kernel::InterventionLevel::SuggestAlternative => "suggest_alternative",
        omega_cognitive_kernel::InterventionLevel::RefuseToDecide => "refuse_to_decide",
    };
    println!("── intervention ──");
    println!("mode              : {mode}");
    println!("max_level         : {max}");
    println!("effective_max     : {eff}");
    println!("friction_threshold: {}", p.friction_threshold);
    println!("audit_escalations : {}", p.audit_escalations);
    println!("note              : path alternatives only if exploration && failures ≥ threshold");
}

pub(crate) fn print_audit_summary(
    log: &AuditLog,
    policy: &InterventionPolicy,
) -> anyhow::Result<()> {
    let s = log.summarize()?;
    println!("╔══════════════════════════════════════════════╗");
    println!("║           Omega audit panel                  ║");
    println!("╚══════════════════════════════════════════════╝");
    println!("log        : {}", log.path.display());
    println!("events     : {}", s.total_events);
    if let (Some(a), Some(b)) = (s.first_ts, s.last_ts) {
        println!("window     : {} → {}", a.to_rfc3339(), b.to_rfc3339());
    }
    print_intervention_block(policy);
    println!("── counts ──");
    println!("steps              : {}", s.steps);
    println!("patches accepted   : {}", s.patches_accepted);
    println!("patches rejected   : {}", s.patches_rejected);
    println!("checkpoints        : {}", s.checkpoints);
    println!("rollbacks          : {}", s.rollbacks);
    println!("task episodes      : {}", s.task_episodes);
    println!("tools allowed      : {}", s.tools_allowed);
    println!("tools denied       : {}", s.tools_denied);
    if let Some(a) = &s.last_action {
        println!("last action        : {a}");
    }
    if let Some(e) = s.last_avg_err {
        println!("last avg_err       : {e:.4}");
    }
    if let Some(d) = s.last_damping {
        println!("last damping       : {d:.4}");
    }
    if !s.action_counts.is_empty() {
        println!("── top actions ──");
        for (name, n) in s.action_counts.iter().take(8) {
            println!("  {name:20} {n}");
        }
    }
    Ok(())
}

pub(crate) fn print_adaptive_eval_report(report: &AdaptiveV1EvalReport) {
    println!(
        "Adaptive Kernel Protocol v1 Evaluation (protocol={}, horizon={}, overall_passed={})",
        report.protocol, report.horizon, report.overall_passed
    );
    println!(
        "{:<11} {:<13} {:>10} {:>10} {:>10} {:>24} {:>8}",
        "seed_set", "scenario", "shadow", "active", "delta", "t95", "settled"
    );
    for set in [&report.discovery, &report.validation] {
        for row in &set.scenarios {
            println!(
                "{:<11} {:<13} {:>10.6} {:>10.6} {:>+10.6} [{:>+9.6}, {:>+9.6}] {:>8.2}",
                set.label,
                format!("{:?}", row.scenario),
                row.shadow_mean_reward,
                row.active_mean_reward,
                row.mean_reward_delta,
                row.t95_low,
                row.t95_high,
                row.active_settled_per_seed
            );
        }
    }
}

pub(crate) fn open_state_store(cli: &Cli) -> anyhow::Result<Box<dyn StateStore>> {
    validate_store_option(cli)?;
    if let Some(store_uri) = cli.store.as_deref() {
        let path = sqlite_store_path(store_uri)?;
        #[cfg(feature = "sqlite")]
        {
            return Ok(Box::new(SqliteStateStore::open(&path)?));
        }
        #[cfg(not(feature = "sqlite"))]
        {
            let _ = path;
            anyhow::bail!(
                "SQLite state store requested, but this binary was built without the `sqlite` feature; rebuild with `--features sqlite` or `--features sqlite-bundled`"
            );
        }
    }
    let resolved = resolve_state_path(state_path(cli).as_deref());
    Ok(Box::new(FileStateStore::new(resolved)))
}

/// Hard safety cap (4 MiB) for a single newline-delimited JSON-RPC stdio message.
pub(crate) const MAX_STDIO_JSONRPC_BYTES: usize = 4 * 1024 * 1024;

pub(crate) enum StdioLine {
    Eof,
    Line(String),
    TooLarge,
}

/// Reads one newline-delimited UTF-8 line capped at `max_bytes`.
///
/// If a line exceeds `max_bytes`, the remaining bytes through the next `\n` (or EOF)
/// are discarded so the framing stays synchronized for subsequent requests.
pub(crate) fn read_bounded_stdio_line<R: std::io::BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<StdioLine> {
    let mut buf = Vec::new();
    let mut oversized = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if oversized {
                return Ok(StdioLine::TooLarge);
            }
            if buf.is_empty() {
                return Ok(StdioLine::Eof);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if !oversized {
                let slice = &available[..pos];
                if buf.len().saturating_add(slice.len()) > max_bytes {
                    oversized = true;
                } else {
                    buf.extend_from_slice(slice);
                }
            }
            reader.consume(pos + 1);
            if oversized {
                return Ok(StdioLine::TooLarge);
            }
            break;
        } else {
            let len = available.len();
            if !oversized {
                if buf.len().saturating_add(len) > max_bytes {
                    oversized = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(available);
                }
            }
            reader.consume(len);
        }
    }
    if buf.ends_with(b"\r") {
        buf.pop();
    }
    String::from_utf8(buf)
        .map(StdioLine::Line)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::args::{Cli, Commands};
    use clap::Parser;

    #[test]
    fn sqlite_store_path_parses_valid_and_rejects_empty_or_unknown_uri() {
        let p = sqlite_store_path("sqlite:///tmp/test.db").unwrap();
        assert_eq!(p, PathBuf::from("/tmp/test.db"));
        assert!(sqlite_store_path("sqlite://").is_err());
        assert!(sqlite_store_path("postgres://localhost/db").is_err());
    }

    #[test]
    fn cli_parses_adaptive_eval_subcommand() {
        let cli = Cli::try_parse_from(["omega-kernel", "adaptive-eval", "--json"]).unwrap();
        assert!(matches!(cli.command, Commands::AdaptiveEval { json: true }));
    }

    #[test]
    fn bounded_stdio_line_rejects_oversize_and_resyncs_on_next_line() {
        let data = b"ok-line\n0123456789abcdef\nnext-ok\r\n";
        let mut cursor = std::io::Cursor::new(&data[..]);
        assert!(matches!(
            read_bounded_stdio_line(&mut cursor, 10).unwrap(),
            StdioLine::Line(ref s) if s == "ok-line"
        ));
        assert!(matches!(
            read_bounded_stdio_line(&mut cursor, 10).unwrap(),
            StdioLine::TooLarge
        ));
        assert!(matches!(
            read_bounded_stdio_line(&mut cursor, 10).unwrap(),
            StdioLine::Line(ref s) if s == "next-ok"
        ));
        assert!(matches!(
            read_bounded_stdio_line(&mut cursor, 10).unwrap(),
            StdioLine::Eof
        ));
    }
}
