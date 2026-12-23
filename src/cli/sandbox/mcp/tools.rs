//! Sandbox MCP tool execution handlers, container IO helpers, and static command auditing.

use super::{
    ALLOWED_EXEC_BINARIES, CAD_BRACKET_SCAD, CONTAINER_PREFIX, CONTAINER_TMPFS_ENV_FLAGS,
    MCP_PROTOCOL_VERSION, PCB_LED_BOARD_SRC, PCB_RUNNER_PY,
};
use anyhow::{bail, Context, Result};
use omega_cognitive_kernel::contracts::MCP_SANDBOX_GATEWAY_VERSION;
use omega_cognitive_kernel::safety::crypto::{hex_encode, sha256};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub(super) fn mcp_tool_response(req_id: &Value, out: &Value) -> Value {
    let is_error = !out.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let text = serde_json::to_string_pretty(out).unwrap_or_else(|_| out.to_string());
    json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "result": {
            "content": [{ "type": "text", "text": text }],
            "isError": is_error,
        }
    })
}

pub(super) fn gui_args_hash(container: &str, action: &str, value: &str) -> String {
    let raw = format!("{container}|{}|{value}", action.trim().to_ascii_lowercase());
    hex_encode(&sha256(raw.as_bytes()))
}

pub(super) fn tail_str(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut start = s.len() - max_bytes;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

/// Validates that a container name begins with `omega-sandbox-` and uses safe chars.
pub(crate) fn validate_container_name(container: &str) -> Result<String> {
    let name = container.trim();
    if !name.starts_with(CONTAINER_PREFIX)
        || name.len() == CONTAINER_PREFIX.len()
        || name.contains("..")
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        bail!(
            "container name must start with '{CONTAINER_PREFIX}', have a non-empty suffix, and contain safe ASCII characters without '..': {container:?}"
        );
    }
    Ok(name.to_string())
}

pub(super) fn contains_blocked_shell_pattern(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let has_word = |word: &str| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|tok| tok == word)
    };
    if has_word("sudo") {
        return true;
    }
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    for (idx, &tok) in tokens.iter().enumerate() {
        if tok == "rm" {
            let mut has_recursive = false;
            let mut has_force = false;
            let mut targets_abs = false;
            for &arg in &tokens[idx + 1..] {
                if arg.starts_with("--") {
                    if arg == "--recursive" {
                        has_recursive = true;
                    } else if arg == "--force" {
                        has_force = true;
                    }
                } else if arg.starts_with('-') && arg.len() > 1 {
                    let flags = &arg[1..];
                    if flags.contains('r') {
                        has_recursive = true;
                    }
                    if flags.contains('f') {
                        has_force = true;
                    }
                } else if arg.starts_with('/') {
                    targets_abs = true;
                }
            }
            if has_recursive && has_force && targets_abs {
                return true;
            }
        }
        if tok == "chmod" {
            for &arg in &tokens[idx + 1..] {
                if matches!(arg, "777" | "0777" | "a+rwx" | "+rwx" | "ugo+rwx") {
                    return true;
                }
            }
        }
    }
    let upper = text.to_ascii_uppercase();
    for pat in [
        "OPENAI_API_KEY",
        "AZURE_OPENAI_API_KEY",
        "NVIDIA_API_KEY",
        "KIMI_API_KEY",
        "DEEPSEEK_API_KEY",
        "OPENROUTER_API_KEY",
        "ANTHROPIC_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "HF_TOKEN",
        "HUGGINGFACE_TOKEN",
        "AWS_SECRET_ACCESS_KEY",
        "STRIPE_SECRET_KEY",
        "SLACK_BOT_TOKEN",
        "OMEGA_STATE_KEY",
        "OMEGA_SANDBOX_TOKEN_SECRET",
        "OMEGA_MCP_VIEW_TOKEN",
    ] {
        if upper.contains(pat) {
            return true;
        }
    }
    false
}

/// Fail-closed check ensuring only allowlisted binaries and safe args run inside sandboxes.
pub(crate) fn audit_container_command(argv: &[String]) -> Result<()> {
    if argv.is_empty() {
        bail!("command argv cannot be empty");
    }
    let raw_bin = argv[0].as_str();
    let binary = if raw_bin.contains('/') || raw_bin.contains('\\') {
        match Path::new(raw_bin).parent().and_then(|p| p.to_str()) {
            Some("/usr/bin" | "/bin" | "/usr/local/bin") => Path::new(raw_bin)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(""),
            _ => bail!("blocked untrusted binary path '{raw_bin}'"),
        }
    } else {
        raw_bin
    };
    if !ALLOWED_EXEC_BINARIES.contains(&binary) {
        bail!(
            "blocked binary '{binary}'; allowed: {}",
            ALLOWED_EXEC_BINARIES.join(", ")
        );
    }
    let joined = argv.join(" ");
    if contains_blocked_shell_pattern(&joined) {
        bail!("blocked unsafe or secret-bearing token in container command");
    }
    Ok(())
}

/// Resolves a model-neutral host provider without ever exposing raw key values.
pub(crate) fn resolve_provider(provider: &str) -> Result<Value> {
    let key = provider.trim().to_ascii_lowercase();
    let (env_key, default_base_url, protocol) = match key.as_str() {
        "openai" => (
            "OPENAI_API_KEY",
            "https://api.openai.com/v1",
            "openai-compatible",
        ),
        "deepseek" => (
            "DEEPSEEK_API_KEY",
            "https://api.deepseek.com/v1",
            "openai-compatible",
        ),
        "kimi" => (
            "KIMI_API_KEY",
            "https://api.moonshot.cn/v1",
            "openai-compatible",
        ),
        "nvidia" => (
            "NVIDIA_API_KEY",
            "https://integrate.api.nvidia.com/v1",
            "openai-compatible",
        ),
        "openrouter" => (
            "OPENROUTER_API_KEY",
            "https://openrouter.ai/api/v1",
            "openai-compatible",
        ),
        "anthropic" => (
            "ANTHROPIC_API_KEY",
            "https://api.anthropic.com/v1",
            "anthropic",
        ),
        "gemini" => (
            "GEMINI_API_KEY",
            "https://generativelanguage.googleapis.com/v1beta",
            "gemini",
        ),
        "ollama" => ("", "http://127.0.0.1:11434/v1", "openai-compatible"),
        "mock" => ("", "mock://local-offline", "mock"),
        other => bail!(
            "unsupported provider '{other}'; supported: anthropic, deepseek, gemini, kimi, mock, nvidia, ollama, openai, openrouter"
        ),
    };
    let key_configured = env_key.is_empty()
        || std::env::var(env_key)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
    let base_url = if key == "openai" {
        std::env::var("OPENAI_BASE_URL").unwrap_or_else(|_| default_base_url.to_string())
    } else {
        default_base_url.to_string()
    };
    Ok(json!({
        "provider": key,
        "protocol": protocol,
        "base_url": base_url,
        "host_env_key": if env_key.is_empty() { Value::Null } else { json!(env_key) },
        "credentials_configured_on_host": key_configured,
        "sandbox_credential_exposure": "ZERO (host-only routing)",
    }))
}

pub(super) fn run_cmd(cmd: &[String]) -> Result<std::process::Output> {
    if cmd.is_empty() {
        bail!("cannot execute empty command");
    }
    Command::new(&cmd[0])
        .args(&cmd[1..])
        .output()
        .with_context(|| format!("failed to execute `{}`", cmd[0]))
}

pub(super) fn write_container_bytes(
    container: &str,
    container_path: &str,
    data: &[u8],
) -> Result<std::process::Output> {
    let mut cmd = Command::new("docker");
    cmd.args(["exec", "-i"])
        .args(CONTAINER_TMPFS_ENV_FLAGS)
        .args([
            container,
            "python3",
            "-c",
            "import pathlib, sys; p = pathlib.Path(sys.argv[1]); p.parent.mkdir(parents=True, exist_ok=True); p.write_bytes(sys.stdin.buffer.read())",
            container_path,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .context("failed to spawn `docker exec` for tmpfs write")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(data)?;
    }
    child
        .wait_with_output()
        .context("failed waiting on `docker exec` tmpfs write")
}

pub(super) fn read_container_bytes(
    container: &str,
    container_path: &str,
    host_path: &Path,
) -> Result<(bool, usize, String, Option<String>)> {
    let out = Command::new("docker")
        .args(["exec", container, "cat", container_path])
        .output()
        .context("failed to execute `docker exec cat`")?;
    if !out.status.success() {
        return Ok((
            false,
            0,
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
            None,
        ));
    }
    if let Some(parent) = host_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(host_path, &out.stdout)?;
    let digest = hex_encode(&sha256(&out.stdout));
    Ok((true, out.stdout.len(), String::new(), Some(digest)))
}

pub(super) fn extract_loopback_cdp_port(ports_col: &str) -> Option<String> {
    let marker = "127.0.0.1:";
    let idx = ports_col.find(marker)?;
    let rest = &ports_col[idx + marker.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || !rest[digits.len()..].starts_with("->9222") {
        return None;
    }
    Some(digits)
}

pub(crate) fn tool_sandbox_list_workers(dry_run: bool) -> Value {
    if dry_run {
        return json!({
            "ok": true,
            "dry_run": true,
            "active_workers": 1,
            "workers": [{
                "name": "omega-sandbox-w1-19222",
                "status": "Up (dry-run)",
                "ports": "127.0.0.1:19222->9222/tcp",
                "cdp_url": "http://127.0.0.1:19222",
            }]
        });
    }
    let out = match run_cmd(&[
        "docker".to_string(),
        "ps".to_string(),
        "--filter".to_string(),
        "label=omega.managed=true".to_string(),
        "--format".to_string(),
        "{{.Names}}\t{{.Status}}\t{{.Ports}}".to_string(),
    ]) {
        Ok(o) => o,
        Err(err) => return json!({ "ok": false, "error": err.to_string() }),
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return json!({ "ok": false, "error": if stderr.is_empty() { "docker ps failed".to_string() } else { stderr } });
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut workers = Vec::new();
    for line in stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let name = parts.next().unwrap_or("");
        let status = parts.next().unwrap_or("");
        let ports = parts.next().unwrap_or("");
        let cdp_url = extract_loopback_cdp_port(ports).map(|p| format!("http://127.0.0.1:{p}"));
        workers.push(json!({
            "name": name,
            "status": status,
            "ports": ports,
            "cdp_url": cdp_url,
        }));
    }
    json!({
        "ok": true,
        "active_workers": workers.len(),
        "workers": workers,
    })
}

pub(crate) fn tool_sandbox_exec_tool(
    container: &str,
    argv: &[String],
    dry_run: bool,
) -> Result<Value> {
    let name = validate_container_name(container)?;
    audit_container_command(argv)?;
    let mut cmd = vec!["docker".to_string(), "exec".to_string(), name.clone()];
    cmd.extend(argv.iter().cloned());
    if dry_run {
        return Ok(json!({
            "ok": true,
            "dry_run": true,
            "container": name,
            "command": cmd,
            "exit_code": 0,
        }));
    }
    let out = run_cmd(&cmd)?;
    Ok(json!({
        "ok": out.status.success(),
        "container": name,
        "exit_code": out.status.code().unwrap_or(-1),
        "stdout": tail_str(&String::from_utf8_lossy(&out.stdout), 4000),
        "stderr": tail_str(&String::from_utf8_lossy(&out.stderr), 2000),
    }))
}

pub(crate) fn tool_sandbox_screenshot(
    container: &str,
    out_dir: &Path,
    dry_run: bool,
) -> Result<Value> {
    let name = validate_container_name(container)?;
    let ts = omega_cognitive_kernel::UtcTimestamp::now().format_compact();
    let container_png = format!("/tmp/omega-sandbox/shot-{ts}.png");
    let host_png = out_dir.join(format!("{name}-{ts}.png"));
    if dry_run {
        return Ok(json!({
            "ok": true,
            "dry_run": true,
            "container": name,
            "host_path": host_png.display().to_string(),
        }));
    }
    fs::create_dir_all(out_dir)?;
    let mut snap_cmd = vec!["docker".to_string(), "exec".to_string()];
    snap_cmd.extend(CONTAINER_TMPFS_ENV_FLAGS.iter().map(|s| (*s).to_string()));
    snap_cmd.extend([name.clone(), "scrot".to_string(), container_png.clone()]);
    let snap = run_cmd(&snap_cmd)?;
    if !snap.status.success() {
        let stderr = String::from_utf8_lossy(&snap.stderr).trim().to_string();
        return Ok(json!({
            "ok": false,
            "container": name,
            "error": if stderr.is_empty() { "scrot failed (is desktop-eng image used?)".to_string() } else { stderr },
        }));
    }
    let (ok, size, err, sha) = read_container_bytes(&name, &container_png, &host_png)?;
    if !ok {
        return Ok(json!({
            "ok": false,
            "container": name,
            "error": if err.is_empty() { "failed to read screenshot from tmpfs".to_string() } else { err },
        }));
    }
    Ok(json!({
        "ok": true,
        "container": name,
        "host_path": host_png.display().to_string(),
        "bytes": size,
        "sha256": sha,
    }))
}

pub(crate) fn tool_sandbox_export_video(
    container: &str,
    out_dir: &Path,
    dry_run: bool,
) -> Result<Value> {
    let name = validate_container_name(container)?;
    let ts = omega_cognitive_kernel::UtcTimestamp::now().format_compact();
    let host_mp4 = out_dir.join(format!("{name}-{ts}.mp4"));
    if dry_run {
        return Ok(json!({
            "ok": true,
            "dry_run": true,
            "container": name,
            "host_path": host_mp4.display().to_string(),
        }));
    }
    fs::create_dir_all(out_dir)?;
    let (ok, size, err, sha) =
        read_container_bytes(&name, "/tmp/omega-sandbox/session.mp4", &host_mp4)?;
    if !ok || size == 0 {
        return Ok(json!({
            "ok": false,
            "container": name,
            "error": if err.is_empty() { "No session.mp4 found (launch worker with --record-video)".to_string() } else { err },
        }));
    }
    Ok(json!({
        "ok": true,
        "container": name,
        "host_path": host_mp4.display().to_string(),
        "bytes": size,
        "sha256": sha,
    }))
}

pub(crate) fn tool_sandbox_run_engineering_task(
    preset: &str,
    container: Option<&str>,
    provider: &str,
    out_dir: &Path,
    dry_run: bool,
) -> Result<Value> {
    let (title, domain, expected_outputs): (&str, &str, Vec<&str>) = match preset {
        "cad_bracket_3d" => (
            "Parametric 3D L-Bracket CAD Reconstruction (OpenSCAD)",
            "3d_cad",
            vec![
                "/tmp/omega-sandbox/work/bracket.stl",
                "/tmp/omega-sandbox/work/bracket.png",
            ],
        ),
        "pcb_led_board" => (
            "Minimal KiCad PCB Board Verification & SVG Export (kicad-cli)",
            "pcb_layout",
            vec![
                "/tmp/omega-sandbox/work/led_demo.svg",
                "/tmp/omega-sandbox/work/led_drc.json",
            ],
        ),
        "geo_streetview_probe" => (
            "Loopback Chromium CDP Geolocation & DOM Probe",
            "browser_geo",
            vec![],
        ),
        other => bail!(
            "unknown preset '{other}'; supported: cad_bracket_3d, geo_streetview_probe, pcb_led_board"
        ),
    };
    let provider_info = resolve_provider(provider)?;

    let (container_name, cdp_url) = match container {
        None => {
            let listed = tool_sandbox_list_workers(dry_run);
            let workers = listed
                .get("workers")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if !listed.get("ok").and_then(Value::as_bool).unwrap_or(false) || workers.is_empty() {
                return Ok(json!({
                    "ok": false,
                    "error": "No active omega-sandbox worker found; run `omega-kernel sandbox up` first.",
                }));
            }
            let name = workers[0]
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let cdp = workers[0]
                .get("cdp_url")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            (name, cdp)
        }
        Some(raw) => {
            let name = validate_container_name(raw)?;
            let mut cdp = None;
            if !dry_run {
                let listed = tool_sandbox_list_workers(false);
                if let Some(workers) = listed.get("workers").and_then(Value::as_array) {
                    for w in workers {
                        if w.get("name").and_then(Value::as_str) == Some(name.as_str()) {
                            cdp = w
                                .get("cdp_url")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            break;
                        }
                    }
                }
            }
            (name, cdp)
        }
    };

    if dry_run {
        return Ok(json!({
            "ok": true,
            "dry_run": true,
            "preset": preset,
            "title": title,
            "domain": domain,
            "container": container_name,
            "provider": provider_info,
            "expected_outputs": expected_outputs,
        }));
    }

    fs::create_dir_all(out_dir)?;

    if preset == "geo_streetview_probe" {
        let Some(url) = cdp_url else {
            return Ok(json!({
                "ok": false,
                "container": container_name,
                "error": "Could not resolve loopback CDP URL for worker",
            }));
        };
        #[cfg(feature = "ureq")]
        {
            let version_url = format!("{url}/json/version");
            match ureq::get(&version_url).call() {
                Ok(mut resp) => {
                    let body = resp.body_mut().read_to_string().unwrap_or_default();
                    let info: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
                    return Ok(json!({
                        "ok": true,
                        "preset": preset,
                        "container": container_name,
                        "provider": provider_info,
                        "cdp_url": url,
                        "browser": info.get("Browser").cloned().unwrap_or(Value::Null),
                        "protocol_version": info.get("Protocol-Version").cloned().unwrap_or(Value::Null),
                    }));
                }
                Err(err) => {
                    return Ok(json!({
                        "ok": false,
                        "container": container_name,
                        "cdp_url": url,
                        "error": err.to_string(),
                    }));
                }
            }
        }
        #[cfg(not(feature = "ureq"))]
        {
            return Ok(json!({
                "ok": false,
                "container": container_name,
                "cdp_url": url,
                "error": "HTTP probe requires building omega-kernel with the `ureq` feature",
            }));
        }
    }

    let _ = run_cmd(&[
        "docker".to_string(),
        "exec".to_string(),
        container_name.clone(),
        "mkdir".to_string(),
        "-p".to_string(),
        "/tmp/omega-sandbox/work".to_string(),
    ]);

    if preset == "cad_bracket_3d" {
        let scad_local = out_dir.join(format!("{container_name}-bracket.scad"));
        fs::write(&scad_local, CAD_BRACKET_SCAD.as_bytes())?;
        let wproc = write_container_bytes(
            &container_name,
            "/tmp/omega-sandbox/work/bracket.scad",
            CAD_BRACKET_SCAD.as_bytes(),
        )?;
        if !wproc.status.success() {
            return Ok(json!({
                "ok": false,
                "preset": preset,
                "container": container_name,
                "error": String::from_utf8_lossy(&wproc.stderr).trim().to_string(),
            }));
        }
        let mut stl_cmd = vec!["docker".to_string(), "exec".to_string()];
        stl_cmd.extend(CONTAINER_TMPFS_ENV_FLAGS.iter().map(|s| (*s).to_string()));
        stl_cmd.extend([
            container_name.clone(),
            "openscad".to_string(),
            "-o".to_string(),
            "/tmp/omega-sandbox/work/bracket.stl".to_string(),
            "/tmp/omega-sandbox/work/bracket.scad".to_string(),
        ]);
        let stl_proc = run_cmd(&stl_cmd)?;

        let mut png_cmd = vec!["docker".to_string(), "exec".to_string()];
        png_cmd.extend(CONTAINER_TMPFS_ENV_FLAGS.iter().map(|s| (*s).to_string()));
        png_cmd.extend([
            container_name.clone(),
            "openscad".to_string(),
            "--imgsize=800,600".to_string(),
            "-o".to_string(),
            "/tmp/omega-sandbox/work/bracket.png".to_string(),
            "/tmp/omega-sandbox/work/bracket.scad".to_string(),
        ]);
        let png_proc = run_cmd(&png_cmd)?;

        let host_stl = out_dir.join(format!("{container_name}-bracket.stl"));
        let host_png = out_dir.join(format!("{container_name}-bracket.png"));
        let (stl_ok, stl_bytes, _, stl_sha) = read_container_bytes(
            &container_name,
            "/tmp/omega-sandbox/work/bracket.stl",
            &host_stl,
        )?;
        let (png_ok, png_bytes, _, png_sha) = read_container_bytes(
            &container_name,
            "/tmp/omega-sandbox/work/bracket.png",
            &host_png,
        )?;
        let combined_stderr = format!(
            "{}\n{}",
            String::from_utf8_lossy(&stl_proc.stderr),
            String::from_utf8_lossy(&png_proc.stderr)
        );
        return Ok(json!({
            "ok": stl_proc.status.success() && stl_ok && stl_bytes > 0,
            "preset": preset,
            "container": container_name,
            "provider": provider_info,
            "artifacts": {
                "stl_path": host_stl.display().to_string(),
                "stl_bytes": stl_bytes,
                "stl_sha256": stl_sha,
                "png_path": host_png.display().to_string(),
                "png_bytes": if png_ok { png_bytes } else { 0 },
                "png_sha256": png_sha,
            },
            "stderr": tail_str(combined_stderr.trim(), 1500),
        }));
    }

    // pcb_led_board (supports KiCad 7+/8+ `kicad-cli` and Debian Bookworm KiCad 6 `pcbnew`)
    let pcb_local = out_dir.join(format!("{container_name}-led_demo.kicad_pcb"));
    fs::write(&pcb_local, PCB_LED_BOARD_SRC.as_bytes())?;
    let wproc = write_container_bytes(
        &container_name,
        "/tmp/omega-sandbox/work/led_demo.kicad_pcb",
        PCB_LED_BOARD_SRC.as_bytes(),
    )?;
    if !wproc.status.success() {
        return Ok(json!({
            "ok": false,
            "preset": preset,
            "container": container_name,
            "error": String::from_utf8_lossy(&wproc.stderr).trim().to_string(),
        }));
    }

    let mut run_py = vec!["docker".to_string(), "exec".to_string()];
    run_py.extend(CONTAINER_TMPFS_ENV_FLAGS.iter().map(|s| (*s).to_string()));
    run_py.extend([
        container_name.clone(),
        "python3".to_string(),
        "-c".to_string(),
        PCB_RUNNER_PY.to_string(),
    ]);
    let run_proc = run_cmd(&run_py)?;
    let host_svg = out_dir.join(format!("{container_name}-led_demo.svg"));
    let host_drc = out_dir.join(format!("{container_name}-led_drc.json"));
    let (svg_ok, svg_bytes, _, svg_sha) = read_container_bytes(
        &container_name,
        "/tmp/omega-sandbox/work/led_demo.svg",
        &host_svg,
    )?;
    let (drc_ok, drc_bytes, _, drc_sha) = read_container_bytes(
        &container_name,
        "/tmp/omega-sandbox/work/led_drc.json",
        &host_drc,
    )?;
    Ok(json!({
        "ok": run_proc.status.success() && svg_ok && svg_bytes > 0,
        "preset": preset,
        "container": container_name,
        "provider": provider_info,
        "artifacts": {
            "svg_path": host_svg.display().to_string(),
            "svg_bytes": if svg_ok { svg_bytes } else { 0 },
            "svg_sha256": svg_sha,
            "drc_path": host_drc.display().to_string(),
            "drc_bytes": if drc_ok { drc_bytes } else { 0 },
            "drc_sha256": drc_sha,
        },
        "stdout": tail_str(String::from_utf8_lossy(&run_proc.stdout).trim(), 1000),
        "stderr": tail_str(String::from_utf8_lossy(&run_proc.stderr).trim(), 1500),
    }))
}

/// Returns the 6-tool MCP catalog exposed by the native Rust sandbox gateway.
pub(crate) fn mcp_tools_catalog() -> Vec<Value> {
    vec![
        json!({
            "name": "sandbox_list_workers",
            "description": "List active hard-isolated Omega Docker sandboxes and their loopback-only CDP ports.",
            "inputSchema": {
                "type": "object",
                "properties": { "dry_run": { "type": "boolean", "default": false } },
            },
        }),
        json!({
            "name": "sandbox_exec_tool",
            "description": "Execute an allowlisted engineering CLI tool (openscad, solvespace-cli, kicad-cli, python3) inside an isolated sandbox.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "container": { "type": "string" },
                    "argv": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean", "default": false },
                },
                "required": ["container", "argv"],
            },
        }),
        json!({
            "name": "sandbox_gui_action",
            "description": "Send a bounded X11 mouse/keyboard action via xdotool to DISPLAY=:99 inside a sandbox (fail-closed TokenBook approval gate for risky inputs).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "container": { "type": "string" },
                    "action": { "type": "string", "enum": ["mousemove", "click", "type", "key"] },
                    "value": { "type": "string" },
                    "approved": { "type": "boolean", "default": false },
                    "approval_token": { "type": "string" },
                    "approval_owner": { "type": "string", "default": "operator" },
                    "dry_run": { "type": "boolean", "default": false },
                },
                "required": ["container", "action", "value"],
            },
        }),
        json!({
            "name": "sandbox_screenshot",
            "description": "Capture a live PNG screenshot from a sandbox virtual display (:99) onto the host with SHA-256 verification.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "container": { "type": "string" },
                    "dry_run": { "type": "boolean", "default": false },
                },
                "required": ["container"],
            },
        }),
        json!({
            "name": "sandbox_export_video",
            "description": "Export the recorded ffmpeg session MP4 replay from an isolated sandbox onto the host with SHA-256 verification.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "container": { "type": "string" },
                    "dry_run": { "type": "boolean", "default": false },
                },
                "required": ["container"],
            },
        }),
        json!({
            "name": "sandbox_run_engineering_task",
            "description": "Run a verifiable hardcore desktop-engineering preset (cad_bracket_3d, pcb_led_board, geo_streetview_probe) inside an isolated worker.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "enum": ["cad_bracket_3d", "pcb_led_board", "geo_streetview_probe"] },
                    "container": { "type": "string" },
                    "provider": { "type": "string", "default": "mock" },
                    "dry_run": { "type": "boolean", "default": false },
                },
                "required": ["preset"],
            },
        }),
    ]
}

/// Lists supported providers and presets summary.
pub(crate) fn summary_json() -> Value {
    let mut providers: BTreeMap<&str, &str> = BTreeMap::new();
    for p in [
        "anthropic",
        "deepseek",
        "gemini",
        "kimi",
        "mock",
        "nvidia",
        "ollama",
        "openai",
        "openrouter",
    ] {
        providers.insert(p, "host-only");
    }
    json!({
        "ok": true,
        "contract_version": MCP_SANDBOX_GATEWAY_VERSION,
        "protocol": MCP_PROTOCOL_VERSION,
        "providers": providers.keys().copied().collect::<Vec<_>>(),
        "presets": ["cad_bracket_3d", "geo_streetview_probe", "pcb_led_board"],
    })
}
