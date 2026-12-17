//! Launch or verify the localhost-only Omega Dual-Brain Control Panel.
//!
//! Keeps the zero-dependency Python control panel (`scripts/omega-control-panel.py`)
//! reachable via a short `omega-kernel panel` CLI entrypoint without duplicating
//! HTTP server logic in Rust.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Relative path from repository root to the control panel script.
pub(crate) const PANEL_SCRIPT_REL: &str = "scripts/omega-control-panel.py";

/// Arguments for `omega-kernel panel`.
#[derive(Debug, Clone)]
pub(crate) struct PanelArgs {
    pub port: u16,
    pub repo_root: Option<PathBuf>,
    pub open: bool,
    pub sandbox: bool,
    pub check_only: bool,
    pub json: bool,
}

/// Resolved launch plan for the control panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PanelLaunchPlan {
    pub python_bin: String,
    pub script_path: PathBuf,
    pub args: Vec<String>,
    pub panel_url: String,
    pub sandbox_url: String,
}

/// Locate `scripts/omega-control-panel.py` starting from explicit override,
/// `OMEGA_REPO_ROOT`, current working directory ancestors, or executable ancestors.
pub(crate) fn find_panel_script(
    explicit_repo_root: Option<&Path>,
    cwd: Option<&Path>,
    exe_path: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(root) = explicit_repo_root {
        let candidate = root.join(PANEL_SCRIPT_REL);
        if candidate.is_file() {
            return Ok(candidate);
        }
        return Err(format!(
            "control panel script not found under --repo-root '{}': expected '{}'",
            root.display(),
            candidate.display()
        ));
    }

    if let Ok(env_root) = env::var("OMEGA_REPO_ROOT") {
        let root = PathBuf::from(env_root.trim());
        if !root.as_os_str().is_empty() {
            let candidate = root.join(PANEL_SCRIPT_REL);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    for start in [cwd, exe_path.and_then(Path::parent)].into_iter().flatten() {
        for ancestor in start.ancestors() {
            let candidate = ancestor.join(PANEL_SCRIPT_REL);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(format!(
        "could not locate '{PANEL_SCRIPT_REL}' from current directory or executable ancestors; \
         run inside an omega-cognitive-kernel checkout or pass --repo-root <PATH> \
         (or set OMEGA_REPO_ROOT)"
    ))
}

/// Resolve an available Python 3 interpreter on `PATH`.
pub(crate) fn detect_python_binary() -> Result<String, String> {
    let candidates = if cfg!(windows) {
        ["python", "python3"]
    } else {
        ["python3", "python"]
    };

    for bin in candidates {
        if let Ok(output) = Command::new(bin).arg("--version").output() {
            if output.status.success() {
                return Ok(bin.to_string());
            }
        }
    }

    Err(
        "Python 3 interpreter not found on PATH (`python3` / `python`); install Python 3.10+ \
         to launch the zero-dependency Omega Control Panel"
            .to_string(),
    )
}

/// Build the exact command plan for launching the control panel.
pub(crate) fn build_launch_plan(
    args: &PanelArgs,
    python_bin: String,
    script_path: PathBuf,
) -> PanelLaunchPlan {
    let mut cmd_args = vec![
        script_path.to_string_lossy().into_owned(),
        "--port".to_string(),
        args.port.to_string(),
    ];
    if args.open {
        cmd_args.push("--open".to_string());
    }
    if args.sandbox {
        cmd_args.push("--sandbox".to_string());
    }

    PanelLaunchPlan {
        python_bin,
        script_path,
        args: cmd_args,
        panel_url: format!("http://127.0.0.1:{}/", args.port),
        sandbox_url: format!("http://127.0.0.1:{}/sandbox", args.port),
    }
}

/// Execute `omega-kernel panel`.
pub(crate) fn run_panel(args: &PanelArgs) -> anyhow::Result<()> {
    let cwd = env::current_dir().ok();
    let exe = env::current_exe().ok();
    let script_path = find_panel_script(args.repo_root.as_deref(), cwd.as_deref(), exe.as_deref())
        .map_err(anyhow::Error::msg)?;
    let python_bin = detect_python_binary().map_err(anyhow::Error::msg)?;
    let plan = build_launch_plan(args, python_bin, script_path);

    if args.check_only {
        if args.json {
            let payload = serde_json::json!({
                "ready": true,
                "python": plan.python_bin,
                "script": plan.script_path.to_string_lossy(),
                "port": args.port,
                "panel_url": plan.panel_url,
                "sandbox_url": plan.sandbox_url,
                "open": args.open,
                "sandbox": args.sandbox,
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
        } else {
            println!("Omega Control Panel ready:");
            println!("  Python:  {}", plan.python_bin);
            println!("  Script:  {}", plan.script_path.display());
            println!("  Panel:   {}", plan.panel_url);
            println!("  Sandbox: {}", plan.sandbox_url);
        }
        return Ok(());
    }

    let status = Command::new(&plan.python_bin)
        .args(&plan.args)
        .status()
        .map_err(|err| anyhow::anyhow!("failed to launch '{}': {err}", plan.python_bin))?;

    if !status.success() {
        anyhow::bail!("control panel exited with status {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = env::temp_dir().join(format!("omega_{prefix}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn find_panel_script_discovers_from_nested_cwd() {
        let root = make_temp_dir("panel_discover");
        let scripts_dir = root.join("scripts");
        let nested = root.join("examples").join("mcp");
        fs::create_dir_all(&scripts_dir).expect("create scripts dir");
        fs::create_dir_all(&nested).expect("create nested dir");
        let script = scripts_dir.join("omega-control-panel.py");
        fs::write(&script, "# stub\n").expect("write stub script");

        let found = find_panel_script(None, Some(&nested), None).expect("should discover script");
        assert_eq!(found, script);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn find_panel_script_honors_explicit_repo_root_and_reports_missing() {
        let root = make_temp_dir("panel_explicit");
        let err = find_panel_script(Some(&root), None, None).expect_err("missing script must err");
        assert!(err.contains("--repo-root"));

        let scripts_dir = root.join("scripts");
        fs::create_dir_all(&scripts_dir).expect("create scripts dir");
        let script = scripts_dir.join("omega-control-panel.py");
        fs::write(&script, "# stub\n").expect("write stub script");

        let found = find_panel_script(Some(&root), None, None).expect("explicit root must succeed");
        assert_eq!(found, script);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_launch_plan_wires_port_open_and_sandbox_flags() {
        let args = PanelArgs {
            port: 8899,
            repo_root: None,
            open: true,
            sandbox: true,
            check_only: false,
            json: false,
        };
        let plan = build_launch_plan(
            &args,
            "python3".to_string(),
            PathBuf::from("/repo/scripts/omega-control-panel.py"),
        );
        assert_eq!(plan.python_bin, "python3");
        assert_eq!(
            plan.args,
            vec![
                "/repo/scripts/omega-control-panel.py",
                "--port",
                "8899",
                "--open",
                "--sandbox",
            ]
        );
        assert_eq!(plan.panel_url, "http://127.0.0.1:8899/");
        assert_eq!(plan.sandbox_url, "http://127.0.0.1:8899/sandbox");
    }
}
