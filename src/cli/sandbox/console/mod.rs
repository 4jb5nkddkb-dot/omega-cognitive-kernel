//! Pure-Rust, zero-dependency Tailscale mobile console embedded directly inside
//! the `omega-kernel` single binary (`v5.0.1`).
//!
//! Works out-of-the-box from any standalone release archive without Python or a
//! repository checkout:
//! - **Security-first binding**: `--bind auto` binds to local Tailscale IPv4
//!   (`100.x.y.z`) when available or falls back to `127.0.0.1`.
//! - **One-tap Emergency Kill Switch**: `GET /api/kill-switch`,
//!   `POST /api/kill-switch/trip`, `POST /api/kill-switch/clear`.
//! - **One-tap Mobile HITL Approvals**: backed directly by Rust `ApprovalStore`
//!   at `<state-dir>/approvals.json` (`GET /api/approvals`,
//!   `POST /api/approvals/<uuid>/approve|deny`).
//! - **3D / PCB / Video Artifact Gallery**: strict path-traversal and extension
//!   allowlist protection (`GET /api/artifacts`, `GET /files/<name>`).

mod html;
mod http;

use anyhow::{Context, Result};
use http::{handle_connection, write_http_response};
use omega_cognitive_kernel::runtime::approvals::{ApprovalStatus, ApprovalStore, ApprovalTicket};
use serde_json::{json, Value};
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

pub(super) const MAX_HEADER_LINE_BYTES: usize = 8192;
pub(super) const MAX_HEADER_COUNT: usize = 64;
const MAX_CONCURRENT_CONNECTIONS: usize = 32;
pub(super) const CONSOLE_CSRF_HEADER: &str = "x-omega-console";
pub(super) const FILE_SANDBOX_CSP: &str = "Content-Security-Policy: default-src 'none'; sandbox";
use std::time::UNIX_EPOCH;
use uuid::Uuid;

/// Configuration for the embedded Rust Tailscale mobile console.
#[derive(Debug, Clone)]
pub(crate) struct ConsoleConfig {
    pub(crate) artifact_dir: PathBuf,
    pub(crate) state_dir: PathBuf,
    pub(crate) kill_switch_path: PathBuf,
    pub(crate) fleet_manifest: PathBuf,
    pub(crate) bind: String,
    pub(crate) port: u16,
    pub(crate) dry_run: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ArtifactEntry {
    name: String,
    ext: String,
    category: &'static str,
    size_bytes: u64,
    size_human: String,
    mtime_epoch: i64,
    mtime_iso: String,
    url: String,
    download_url: String,
    json_summary: Option<Vec<(String, String)>>,
    json_preview: Option<String>,
    text_preview: Option<String>,
}

/// True when binding `host` would expose the console beyond local/private/tailnet networks.
/// Wildcard binds and unparseable hostnames are treated as exposed (fail-closed).
fn host_is_publicly_exposed(host: &str) -> bool {
    use std::net::IpAddr;
    let Ok(ip) = host
        .trim_matches(|c| c == '[' || c == ']')
        .parse::<IpAddr>()
    else {
        return host != "localhost";
    };
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let cgnat = o[0] == 100 && (64..=127).contains(&o[1]); // Tailscale
            !(v4.is_loopback() || v4.is_private() || v4.is_link_local() || cgnat)
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            let unique_local = seg0 & 0xfe00 == 0xfc00;
            let link_local = seg0 & 0xffc0 == 0xfe80;
            !(v6.is_loopback() || unique_local || link_local)
        }
    }
}

pub(super) fn content_type_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".gif" => Some("image/gif"),
        ".svg" => Some("image/svg+xml"),
        ".json" => Some("application/json; charset=utf-8"),
        ".stl" => Some("model/stl"),
        ".scad" | ".kicad_pcb" | ".txt" | ".log" => Some("text/plain; charset=utf-8"),
        ".mp4" => Some("video/mp4"),
        ".webm" => Some("video/webm"),
        _ => None,
    }
}

fn category_for_ext(ext: &str) -> &'static str {
    match ext {
        ".png" | ".jpg" | ".jpeg" | ".gif" | ".stl" | ".scad" => "cad",
        ".svg" | ".json" | ".kicad_pcb" => "pcb",
        ".mp4" | ".webm" => "video",
        _ => "other",
    }
}

pub(super) fn format_bytes(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.2} MB", size as f64 / (1024.0 * 1024.0))
    }
}

pub(super) fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(super) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Detects the first Tailscale IPv4 address if `tailscale` CLI is connected.
pub(crate) fn detect_tailscale_ip() -> Option<String> {
    let output = Command::new("tailscale").args(["ip", "-4"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && line.contains('.'))
        .map(ToOwned::to_owned)
}

/// Resolves `--bind` into `(host, source_label)` without accidental public wildcard exposure.
pub(crate) fn resolve_bind_host(bind_arg: &str) -> (String, &'static str) {
    let raw = bind_arg.trim();
    if raw.eq_ignore_ascii_case("auto") {
        if let Some(ip) = detect_tailscale_ip() {
            return (ip, "tailscale");
        }
        return ("127.0.0.1".to_string(), "loopback-fallback");
    }
    (raw.to_string(), "explicit")
}

/// Fail-closed path resolver: allows only regular allowlisted files directly inside `root`.
pub(crate) fn safe_resolve_artifact(root: &Path, requested_name: &str) -> Option<PathBuf> {
    let decoded = percent_decode(requested_name);
    let cleaned = decoded.trim_start_matches('/');
    if cleaned.is_empty()
        || cleaned.contains('/')
        || cleaned.contains('\\')
        || cleaned.starts_with('.')
    {
        return None;
    }
    let ext = Path::new(cleaned)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))?;
    content_type_for_ext(&ext)?;

    let root_canon = fs::canonicalize(root).ok()?;
    let candidate = fs::canonicalize(root_canon.join(cleaned)).ok()?;
    if !candidate.starts_with(&root_canon) || !candidate.is_file() {
        return None;
    }
    Some(candidate)
}

pub(super) fn list_artifacts(root: &Path) -> Vec<ArtifactEntry> {
    let Ok(root_canon) = fs::canonicalize(root) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&root_canon) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(canon) = fs::canonicalize(&path) else {
            continue;
        };
        if !canon.starts_with(&root_canon) || !canon.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Some(ext) = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_ascii_lowercase()))
        else {
            continue;
        };
        if content_type_for_ext(&ext).is_none() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let size_bytes = meta.len();
        let mtime_epoch = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let mtime_iso = omega_cognitive_kernel::UtcTimestamp::from_unix_secs(mtime_epoch)
            .map(|dt| dt.format_display_utc())
            .unwrap_or_else(|| "unknown".to_string());

        let mut json_summary = None;
        let mut json_preview = None;
        let mut text_preview = None;

        if ext == ".json" && size_bytes <= 65_536 {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    if let Some(obj) = val.as_object() {
                        let keys = [
                            "backend",
                            "kicad_version",
                            "net_count",
                            "track_count",
                            "footprint_count",
                            "violations",
                        ];
                        let pairs: Vec<(String, String)> = keys
                            .iter()
                            .filter_map(|k| obj.get(*k).map(|v| ((*k).to_string(), v.to_string())))
                            .collect();
                        if !pairs.is_empty() {
                            json_summary = Some(pairs);
                        }
                        if let Ok(pretty) = serde_json::to_string_pretty(&val) {
                            json_preview = Some(pretty.chars().take(1200).collect());
                        }
                    }
                }
            }
        } else if matches!(ext.as_str(), ".scad" | ".kicad_pcb" | ".txt" | ".log")
            && size_bytes <= 32_768
        {
            if let Ok(raw) = fs::read_to_string(&path) {
                text_preview = Some(raw.chars().take(900).collect());
            }
        }

        let encoded = percent_encode(name);
        items.push(ArtifactEntry {
            name: name.to_string(),
            category: category_for_ext(&ext),
            ext,
            size_bytes,
            size_human: format_bytes(size_bytes),
            mtime_epoch,
            mtime_iso,
            url: format!("/files/{encoded}"),
            download_url: format!("/files/{encoded}?download=1"),
            json_summary,
            json_preview,
            text_preview,
        });
    }
    items.sort_by(|a, b| {
        b.mtime_epoch
            .cmp(&a.mtime_epoch)
            .then_with(|| a.name.cmp(&b.name))
    });
    items
}

pub(super) fn kill_switch_status(ks_path: &Path) -> Value {
    let active = ks_path.exists();
    let reason = if active {
        fs::read_to_string(ks_path)
            .unwrap_or_default()
            .trim()
            .chars()
            .take(200)
            .collect::<String>()
    } else {
        String::new()
    };
    json!({
        "ok": true,
        "active": active,
        "path": ks_path.display().to_string(),
        "reason": reason,
    })
}

pub(super) fn set_kill_switch(ks_path: &Path, active: bool) -> Value {
    if active {
        if let Some(parent) = ks_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let body = format!(
            "TRIPPED at {} by rust-tailscale-console\n",
            omega_cognitive_kernel::UtcTimestamp::now().to_rfc3339()
        );
        let _ = fs::write(ks_path, body);
    } else if ks_path.exists() {
        let _ = fs::remove_file(ks_path);
    }
    kill_switch_status(ks_path)
}

pub(super) fn load_approval_tickets(state_dir: &Path) -> Vec<ApprovalTicket> {
    let path = state_dir.join("approvals.json");
    if !path.is_file() {
        return Vec::new();
    }
    let Ok(store) = ApprovalStore::open(path) else {
        return Vec::new();
    };
    store.list(None).unwrap_or_default()
}

pub(super) fn decide_approval_ticket(
    state_dir: &Path,
    ticket_id_raw: &str,
    approve: bool,
) -> (u16, &'static str, Value) {
    let Ok(uuid) = Uuid::parse_str(ticket_id_raw.trim()) else {
        return (
            400,
            "Bad Request",
            json!({ "ok": false, "error": "invalid ticket UUID" }),
        );
    };
    let path = state_dir.join("approvals.json");
    if !path.is_file() {
        return (
            404,
            "Not Found",
            json!({ "ok": false, "error": format!("approval ticket '{uuid}' not found") }),
        );
    }
    let Ok(store) = ApprovalStore::open(path) else {
        return (
            500,
            "Internal Server Error",
            json!({ "ok": false, "error": "failed to open approval store" }),
        );
    };
    let result = if approve {
        store.approve(
            uuid,
            "mobile-operator",
            Some("approved via Tailscale console".into()),
        )
    } else {
        store.deny(
            uuid,
            "mobile-operator",
            Some("denied via Tailscale console".into()),
        )
    };
    match result {
        Ok(ticket) => (200, "OK", json!({ "ok": true, "ticket": ticket })),
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("not found") {
                (404, "Not Found", json!({ "ok": false, "error": msg }))
            } else {
                (409, "Conflict", json!({ "ok": false, "error": msg }))
            }
        }
    }
}

pub(super) fn read_fleet_worker_count(manifest_path: &Path) -> usize {
    let Ok(raw) = fs::read_to_string(manifest_path) else {
        return 0;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return 0;
    };
    val.get("workers")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0)
}

/// Starts the embedded pure-Rust Tailscale mobile console (or prints JSON summary in `--dry-run`).
pub(crate) fn run_console(cfg: ConsoleConfig) -> Result<()> {
    fs::create_dir_all(&cfg.artifact_dir).with_context(|| {
        format!(
            "failed to create artifact directory {}",
            cfg.artifact_dir.display()
        )
    })?;
    let (host, bind_source) = resolve_bind_host(&cfg.bind);
    let items = list_artifacts(&cfg.artifact_dir);
    let tickets = load_approval_tickets(&cfg.state_dir);
    let pending = tickets
        .iter()
        .filter(|t| t.status == ApprovalStatus::Pending)
        .count();

    let info = json!({
        "ok": true,
        "engine": "rust-native",
        "url": format!("http://{host}:{}/", cfg.port),
        "bind_host": host,
        "bind_source": bind_source,
        "port": cfg.port,
        "artifact_dir": fs::canonicalize(&cfg.artifact_dir).unwrap_or_else(|_| cfg.artifact_dir.clone()).display().to_string(),
        "artifact_count": items.len(),
        "state_dir": cfg.state_dir.display().to_string(),
        "pending_approvals": pending,
        "kill_switch_active": cfg.kill_switch_path.exists(),
        "public_exposure": host_is_publicly_exposed(&host),
    });
    println!("{}", serde_json::to_string_pretty(&info)?);
    if cfg.dry_run {
        return Ok(());
    }

    let listener = TcpListener::bind((host.as_str(), cfg.port))
        .with_context(|| format!("failed to bind Tailscale console on {host}:{}", cfg.port))?;
    let actual_port = listener.local_addr()?.port();
    struct ActiveConnGuard(Arc<AtomicUsize>);
    impl Drop for ActiveConnGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }

    let shared_cfg = Arc::new(cfg);
    let shared_host = Arc::new(host);
    let active_conns = Arc::new(AtomicUsize::new(0));

    for incoming in listener.incoming() {
        let Ok(mut stream) = incoming else {
            continue;
        };
        if active_conns.fetch_add(1, Ordering::AcqRel) >= MAX_CONCURRENT_CONNECTIONS {
            active_conns.fetch_sub(1, Ordering::AcqRel);
            write_http_response(
                &mut stream,
                503,
                "Service Unavailable",
                "text/plain; charset=utf-8",
                b"Too many concurrent connections",
                &[],
            );
            continue;
        }
        let cfg_clone = Arc::clone(&shared_cfg);
        let host_clone = Arc::clone(&shared_host);
        let active_clone = Arc::clone(&active_conns);
        std::thread::spawn(move || {
            let _guard = ActiveConnGuard(active_clone);
            handle_connection(stream, &cfg_clone, &host_clone, actual_port, bind_source);
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
