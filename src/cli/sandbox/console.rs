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

use anyhow::{Context, Result};
use omega_cognitive_kernel::runtime::approvals::{ApprovalStatus, ApprovalStore, ApprovalTicket};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const MAX_HEADER_LINE_BYTES: usize = 8192;
const MAX_HEADER_COUNT: usize = 64;
const MAX_CONCURRENT_CONNECTIONS: usize = 32;
const CONSOLE_CSRF_HEADER: &str = "x-omega-console";
const FILE_SANDBOX_CSP: &str = "Content-Security-Policy: default-src 'none'; sandbox";
use std::time::{Duration, UNIX_EPOCH};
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
struct ArtifactEntry {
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

fn content_type_for_ext(ext: &str) -> Option<&'static str> {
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

fn format_bytes(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.2} MB", size as f64 / (1024.0 * 1024.0))
    }
}

fn html_escape(input: &str) -> String {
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

fn percent_decode(input: &str) -> String {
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

fn list_artifacts(root: &Path) -> Vec<ArtifactEntry> {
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

fn kill_switch_status(ks_path: &Path) -> Value {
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

fn set_kill_switch(ks_path: &Path, active: bool) -> Value {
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

fn load_approval_tickets(state_dir: &Path) -> Vec<ApprovalTicket> {
    let path = state_dir.join("approvals.json");
    if !path.is_file() {
        return Vec::new();
    }
    let Ok(store) = ApprovalStore::open(path) else {
        return Vec::new();
    };
    store.list(None).unwrap_or_default()
}

fn decide_approval_ticket(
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

fn read_fleet_worker_count(manifest_path: &Path) -> usize {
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

fn render_console_html(cfg: &ConsoleConfig, host: &str, port: u16, bind_source: &str) -> String {
    let ks = kill_switch_status(&cfg.kill_switch_path);
    let ks_active = ks["active"].as_bool().unwrap_or(false);
    let tickets = load_approval_tickets(&cfg.state_dir);
    let pending: Vec<&ApprovalTicket> = tickets
        .iter()
        .filter(|t| t.status == ApprovalStatus::Pending)
        .collect();
    let fleet_workers = read_fleet_worker_count(&cfg.fleet_manifest);
    let items = list_artifacts(&cfg.artifact_dir);

    let total_bytes: u64 = items.iter().map(|i| i.size_bytes).sum();
    let cad_count = items.iter().filter(|i| i.category == "cad").count();
    let pcb_count = items.iter().filter(|i| i.category == "pcb").count();
    let vid_count = items.iter().filter(|i| i.category == "video").count();

    let hitl_html = if pending.is_empty() {
        r#"<div class="hitl-empty">当前无待审批的高危操作票据（系统处于安全放行状态）。</div>"#
            .to_string()
    } else {
        pending
            .iter()
            .map(|t| {
                let tid = t.ticket_id.to_string();
                let short_id = &tid[..8];
                let tool = html_escape(&format!("{}/{}", t.server, t.tool));
                let reason = html_escape(&t.reason);
                format!(
                    r#"<div class="hitl-card" id="ticket-{tid}">
  <div class="hitl-head"><span class="badge warn">待审批 HITL</span><span class="meta">{short_id}…</span></div>
  <div class="fname">{tool}</div>
  <div class="hitl-reason">{reason}</div>
  <div class="card-actions">
    <button class="btn approve" data-ticket="{tid}" data-action="approve" onclick="decideTicketEl(this)">批准执行</button>
    <button class="btn deny" data-ticket="{tid}" data-action="deny" onclick="decideTicketEl(this)">拒绝拦截</button>
  </div>
</div>"#
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let cards_html = if items.is_empty() {
        r#"<div class="empty-state">成品目录暂时为空。跑一次 3D 建模或 PCB 导出预设后点右上角刷新即可查看。</div>"#
            .to_string()
    } else {
        items
            .iter()
            .map(|item| {
                let name_esc = html_escape(&item.name);
                let url_esc = html_escape(&item.url);
                let meta = html_escape(&format!("{} · {}", item.size_human, item.mtime_iso));
                let (badge, media) = match item.ext.as_str() {
                    ".png" | ".jpg" | ".jpeg" | ".gif" => (
                        r#"<span class="badge cad">3D 渲染图</span>"#,
                        format!(
                            r#"<div class="media-box dark-mat" data-url="{url_esc}" data-name="{name_esc}" data-light="false" onclick="openLightboxEl(this)"><img src="{url_esc}" alt="{name_esc}" loading="lazy"></div>"#,
                        ),
                    ),
                    ".svg" => (
                        r#"<span class="badge pcb">PCB 矢量图</span>"#,
                        format!(
                            r#"<div class="media-box light-mat" data-url="{url_esc}" data-name="{name_esc}" data-light="true" onclick="openLightboxEl(this)"><img src="{url_esc}" alt="{name_esc}" loading="lazy"></div>"#,
                        ),
                    ),
                    ".mp4" | ".webm" => (
                        r#"<span class="badge video">沙箱录像</span>"#,
                        format!(
                            r#"<div class="media-box dark-mat"><video controls playsinline preload="metadata" src="{url_esc}"></video></div>"#,
                        ),
                    ),
                    ".json" => {
                        let pills = item
                            .json_summary
                            .as_ref()
                            .map(|pairs| {
                                pairs
                                    .iter()
                                    .map(|(k, v)| {
                                        format!(
                                            r#"<span class="kv"><b>{}</b>: {}</span>"#,
                                            html_escape(k),
                                            html_escape(v)
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join("")
                            })
                            .unwrap_or_default();
                        let preview = html_escape(item.json_preview.as_deref().unwrap_or("{}"));
                        (
                            r#"<span class="badge pcb">DRC / 报告</span>"#,
                            format!(
                                r#"<div class="code-box"><div class="kv-row">{pills}</div><pre>{preview}</pre></div>"#
                            ),
                        )
                    }
                    ".stl" => (
                        r#"<span class="badge cad">3D 模型</span>"#,
                        r#"<div class="empty-box">3D STL 模型文件（点击下方下载到本地切片或 3D 查看器打开）</div>"#
                            .to_string(),
                    ),
                    _ => {
                        let preview =
                            html_escape(item.text_preview.as_deref().unwrap_or("(源码文件)"));
                        (
                            r#"<span class="badge other">工程源码</span>"#,
                            format!(r#"<div class="code-box"><pre>{preview}</pre></div>"#),
                        )
                    }
                };
                format!(
                    r#"<article class="card" data-cat="{}">
  <div class="card-head">{badge}<span class="meta">{meta}</span></div>
  <div class="fname">{name_esc}</div>
  {media}
  <div class="card-actions">
    <a class="btn" href="{}" target="_blank" rel="noopener">新窗口打开</a>
    <a class="btn primary" href="{}">下载原文件</a>
  </div>
</article>"#,
                    item.category, item.url, item.download_url
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let access_url = html_escape(&format!("http://{host}:{port}/"));
    let root_label = html_escape(&cfg.artifact_dir.display().to_string());
    let ks_path_label = html_escape(&cfg.kill_switch_path.display().to_string());
    let (ks_cls, ks_title, ks_btn, ks_act) = if ks_active {
        (
            "ks-banner tripped",
            "紧急熔断已激活（所有沙箱高危调用已冻结）",
            "解除熔断恢复运行",
            "clear",
        )
    } else {
        (
            "ks-banner armed",
            "紧急熔断待命（沙箱控制面正常运行）",
            "一键紧急熔断 (ABORT)",
            "trip",
        )
    };

    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>Omega v5 原生移动控制台</title>
<style>
  :root {{ --bg:#0b1020; --card:#141b33; --border:#253055; --text:#eef2ff; --muted:#9aa7cc; --accent:#5b8cff; --cad:#38bdf8; --pcb:#34d399; --video:#f472b6; --danger:#ef4444; --ok:#10b981; --warn:#f59e0b; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif; background:var(--bg); color:var(--text); padding:calc(14px + env(safe-area-inset-top)) 14px calc(96px + env(safe-area-inset-bottom)); }}
  header,.panel-box {{ max-width:960px; margin:0 auto 14px; background:var(--card); border:1px solid var(--border); border-radius:16px; padding:16px; }}
  .top-row {{ display:flex; justify-content:space-between; align-items:center; gap:10px; flex-wrap:wrap; }}
  h1 {{ margin:0; font-size:1.2rem; }} h2 {{ margin:0 0 10px; font-size:1rem; }}
  .sub {{ color:var(--muted); font-size:0.84rem; margin-top:6px; word-break:break-all; }}
  .stats {{ display:flex; gap:10px; flex-wrap:wrap; margin-top:10px; font-size:0.82rem; color:var(--muted); }}
  .stats span {{ background:#0f162b; border:1px solid var(--border); padding:4px 10px; border-radius:999px; }}
  .ks-banner {{ max-width:960px; margin:0 auto 14px; border-radius:16px; padding:14px 16px; display:flex; justify-content:space-between; align-items:center; gap:12px; flex-wrap:wrap; }}
  .ks-banner.armed {{ background:rgba(16,185,129,0.12); border:1px solid rgba(16,185,129,0.45); }}
  .ks-banner.tripped {{ background:rgba(239,68,68,0.18); border:1px solid rgba(239,68,68,0.65); }}
  .ks-btn {{ border:none; border-radius:10px; padding:9px 16px; font-size:0.88rem; font-weight:700; cursor:pointer; color:#fff; }}
  .ks-banner.armed .ks-btn {{ background:var(--danger); }} .ks-banner.tripped .ks-btn {{ background:var(--ok); }}
  .hitl-grid {{ display:grid; grid-template-columns:repeat(auto-fill,minmax(280px,1fr)); gap:12px; }}
  .hitl-card {{ background:#0f162b; border:1px solid rgba(245,158,11,0.45); border-radius:14px; padding:12px; display:flex; flex-direction:column; gap:8px; }}
  .hitl-head {{ display:flex; justify-content:space-between; align-items:center; }}
  .hitl-reason,.hitl-empty {{ font-size:0.84rem; color:var(--muted); }}
  .filters {{ max-width:960px; margin:0 auto 14px; display:flex; gap:8px; flex-wrap:wrap; }}
  .pill {{ background:var(--card); color:var(--text); border:1px solid var(--border); padding:7px 14px; border-radius:999px; font-size:0.86rem; cursor:pointer; }}
  .pill.active {{ background:var(--accent); border-color:var(--accent); color:#fff; font-weight:600; }}
  .grid {{ max-width:960px; margin:0 auto; display:grid; grid-template-columns:repeat(auto-fill,minmax(300px,1fr)); gap:14px; }}
  .card {{ background:var(--card); border:1px solid var(--border); border-radius:16px; padding:14px; display:flex; flex-direction:column; gap:10px; }}
  .card.hidden {{ display:none; }}
  .card-head {{ display:flex; justify-content:space-between; align-items:center; gap:8px; flex-wrap:wrap; }}
  .badge {{ font-size:0.74rem; padding:3px 9px; border-radius:999px; font-weight:600; }}
  .badge.cad {{ background:rgba(56,189,248,0.16); color:var(--cad); }} .badge.pcb {{ background:rgba(52,211,153,0.16); color:var(--pcb); }}
  .badge.video {{ background:rgba(244,114,182,0.16); color:var(--video); }} .badge.warn {{ background:rgba(245,158,11,0.18); color:var(--warn); }}
  .badge.other {{ background:rgba(154,167,204,0.16); color:var(--muted); }}
  .meta {{ color:var(--muted); font-size:0.76rem; }} .fname {{ font-size:0.92rem; font-weight:600; word-break:break-all; }}
  .media-box {{ border-radius:12px; overflow:hidden; border:1px solid var(--border); display:flex; align-items:center; justify-content:center; min-height:180px; cursor:zoom-in; }}
  .dark-mat {{ background:#090d1a; }} .light-mat {{ background:#f8fafc; padding:12px; }}
  .media-box img,.media-box video {{ width:100%; max-height:280px; object-fit:contain; display:block; }}
  .code-box {{ background:#0a0f1f; border:1px solid var(--border); border-radius:12px; padding:10px; overflow-x:auto; }}
  .code-box pre {{ margin:6px 0 0; font-size:0.76rem; color:#dbeafe; white-space:pre-wrap; word-break:break-word; }}
  .kv-row {{ display:flex; gap:6px; flex-wrap:wrap; }} .kv {{ background:#16213e; border:1px solid var(--border); border-radius:8px; padding:3px 8px; font-size:0.75rem; }}
  .empty-box,.empty-state {{ background:#0f162b; border:1px dashed var(--border); border-radius:12px; padding:24px 14px; color:var(--muted); font-size:0.84rem; text-align:center; grid-column:1/-1; }}
  .card-actions {{ display:flex; gap:8px; margin-top:auto; }}
  .btn {{ flex:1; text-align:center; text-decoration:none; font-size:0.84rem; padding:8px 10px; border-radius:10px; border:1px solid var(--border); color:var(--text); background:#0f162b; cursor:pointer; }}
  .btn.primary {{ background:var(--accent); border-color:var(--accent); color:#fff; font-weight:600; }}
  .btn.approve {{ background:var(--ok); border-color:var(--ok); color:#fff; font-weight:700; }}
  .btn.deny {{ background:var(--danger); border-color:var(--danger); color:#fff; font-weight:700; }}
  .refresh-btn {{ background:var(--accent); color:#fff; border:none; border-radius:10px; padding:8px 14px; font-size:0.86rem; font-weight:600; cursor:pointer; }}
  #lightbox {{ position:fixed; inset:0; background:rgba(5,8,18,0.92); display:none; flex-direction:column; align-items:center; justify-content:center; padding:16px; z-index:999; }}
  #lightbox.open {{ display:flex; }} #lightbox-img {{ max-width:96vw; max-height:82vh; object-fit:contain; border-radius:10px; }}
  #lightbox-img.light {{ background:#f8fafc; padding:12px; }} #lightbox-cap {{ color:var(--text); margin-top:10px; font-size:0.88rem; text-align:center; }}
</style>
</head>
<body>
<header>
  <div class="top-row">
    <h1>Omega v5 原生移动控制台与成品预览</h1>
    <div style="display:flex;gap:8px;flex-wrap:wrap;">
      <button class="pill" id="auto-refresh-btn" onclick="toggleAutoRefresh()">自动刷新: 关</button>
      <button class="refresh-btn" onclick="location.reload()">刷新状态</button>
    </div>
  </div>
  <div class="sub">访问地址：{access_url}（{bind_source} · Rust 单二进制内嵌） · 成品目录：{root_label}</div>
  <div class="stats">
    <span>沙箱车队 {fleet_workers}</span>
    <span>待审批 {}</span>
    <span>成品 {} ({})</span>
    <span>3D {cad_count}</span>
    <span>PCB {pcb_count}</span>
    <span>录像 {vid_count}</span>
  </div>
</header>
<section class="{ks_cls}" id="kill-switch-banner">
  <div><strong>{ks_title}</strong><div class="sub" style="margin-top:4px;">熔断文件：{ks_path_label}</div></div>
  <button class="ks-btn" onclick="toggleKillSwitch('{ks_act}')">{ks_btn}</button>
</section>
<section class="panel-box" id="hitl-panel">
  <h2>待审批 HITL 票据（{}）</h2>
  <div class="hitl-grid">{hitl_html}</div>
</section>
<div class="filters">
  <button class="pill active" onclick="filterCards('all', this)">全部 ({})</button>
  <button class="pill" onclick="filterCards('cad', this)">3D 渲染与模型 ({cad_count})</button>
  <button class="pill" onclick="filterCards('pcb', this)">PCB 与校验 ({pcb_count})</button>
  <button class="pill" onclick="filterCards('video', this)">沙箱录像 ({vid_count})</button>
</div>
<main class="grid">{cards_html}</main>
<div id="lightbox" onclick="closeLightbox()"><img id="lightbox-img" src="" alt=""><div id="lightbox-cap"></div></div>
<script>
async function toggleKillSwitch(action) {{
  const msg = action === 'trip' ? '确认立即触发紧急熔断并冻结所有沙箱调用？' : '确认解除紧急熔断并恢复运行？';
  if (!confirm(msg)) return;
  const resp = await fetch('/api/kill-switch/' + action, {{
    method: 'POST',
    headers: {{ 'X-Omega-Console': '1' }},
  }});
  if (resp.ok) location.reload();
}}
async function decideTicket(ticketId, action) {{
  const resp = await fetch('/api/approvals/' + encodeURIComponent(ticketId) + '/' + action, {{
    method: 'POST',
    headers: {{ 'X-Omega-Console': '1' }},
  }});
  if (resp.ok) location.reload();
  else alert('审批操作失败: ' + resp.status);
}}
function decideTicketEl(el) {{
  decideTicket(el.dataset.ticket || '', el.dataset.action || '');
}}
function filterCards(cat, btn) {{
  document.querySelectorAll('.pill').forEach(p => p.classList.remove('active'));
  btn.classList.add('active');
  document.querySelectorAll('.card').forEach(c => c.classList.toggle('hidden', cat !== 'all' && c.dataset.cat !== cat));
}}
function openLightbox(url, name, lightBg) {{
  const lb = document.getElementById('lightbox');
  const img = document.getElementById('lightbox-img');
  img.src = url; img.className = lightBg ? 'light' : '';
  document.getElementById('lightbox-cap').textContent = name + '（轻点空白处关闭）';
  lb.classList.add('open');
}}
function openLightboxEl(el) {{
  openLightbox(el.dataset.url || '', el.dataset.name || '', el.dataset.light === 'true');
}}
function closeLightbox() {{ document.getElementById('lightbox').classList.remove('open'); }}
let autoRefreshTimer = null;
function applyAutoRefresh() {{
  const enabled = localStorage.getItem('omega_console_auto_refresh') === '1';
  const btn = document.getElementById('auto-refresh-btn');
  if (btn) {{
    btn.textContent = enabled ? '自动刷新: 开 (5s)' : '自动刷新: 关';
    btn.classList.toggle('active', enabled);
  }}
  if (autoRefreshTimer) {{ clearInterval(autoRefreshTimer); autoRefreshTimer = null; }}
  if (enabled) {{
    autoRefreshTimer = setInterval(() => {{
      const lb = document.getElementById('lightbox');
      if (!lb || !lb.classList.contains('open')) location.reload();
    }}, 5000);
  }}
}}
function toggleAutoRefresh() {{
  const cur = localStorage.getItem('omega_console_auto_refresh') === '1';
  localStorage.setItem('omega_console_auto_refresh', cur ? '0' : '1');
  applyAutoRefresh();
}}
applyAutoRefresh();
</script>
</body>
</html>"#,
        pending.len(),
        items.len(),
        html_escape(&format_bytes(total_bytes)),
        pending.len(),
        items.len(),
    )
}

fn sanitize_disposition_filename(raw: &str) -> String {
    let sanitized: String = raw
        .chars()
        .filter(|c| !matches!(c, '"' | '\\' | '\r' | '\n' | '\0') && !c.is_control())
        .collect();
    if sanitized.is_empty() {
        "artifact".to_string()
    } else {
        sanitized
    }
}

fn write_http_headers(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    content_type: &str,
    content_length: u64,
    extra_headers: &[&str],
) -> io::Result<()> {
    let mut header = format!(
        "HTTP/1.1 {status_code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {content_length}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n"
    );
    for extra in extra_headers {
        header.push_str(extra);
        header.push_str("\r\n");
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes())
}

fn write_http_response(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[&str],
) {
    if write_http_headers(
        stream,
        status_code,
        reason,
        content_type,
        body.len() as u64,
        extra_headers,
    )
    .is_ok()
    {
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }
}

fn write_json_response(stream: &mut TcpStream, status_code: u16, reason: &str, val: &Value) {
    let body = serde_json::to_vec_pretty(val).unwrap_or_else(|_| b"{}".to_vec());
    write_http_response(
        stream,
        status_code,
        reason,
        "application/json; charset=utf-8",
        &body,
        &[],
    );
}

fn read_bounded_line(
    reader: &mut BufReader<&TcpStream>,
    max_bytes: usize,
) -> Result<Option<String>, ()> {
    let mut buf = Vec::new();
    let n = reader
        .take((max_bytes + 1) as u64)
        .read_until(b'\n', &mut buf)
        .map_err(|_| ())?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(());
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

struct ParsedRequestHead {
    request_line: String,
    has_console_csrf_header: bool,
    is_cross_site: bool,
}

fn read_request_head(stream: &TcpStream) -> Result<Option<ParsedRequestHead>, ()> {
    let mut reader = BufReader::new(stream);
    let Some(request_line) = read_bounded_line(&mut reader, MAX_HEADER_LINE_BYTES)? else {
        return Ok(None);
    };
    let mut has_console_csrf_header = false;
    let mut is_cross_site = false;
    let mut count = 0usize;
    while let Some(hdr) = read_bounded_line(&mut reader, MAX_HEADER_LINE_BYTES)? {
        if hdr == "\r\n" || hdr == "\n" {
            break;
        }
        count += 1;
        if count > MAX_HEADER_COUNT {
            return Err(());
        }
        if let Some((name, val)) = hdr.split_once(':') {
            let name_lc = name.trim().to_ascii_lowercase();
            let val_trimmed = val.trim();
            if name_lc == CONSOLE_CSRF_HEADER && val_trimmed == "1" {
                has_console_csrf_header = true;
            } else if name_lc == "sec-fetch-site" && val_trimmed.eq_ignore_ascii_case("cross-site")
            {
                is_cross_site = true;
            }
        }
    }
    Ok(Some(ParsedRequestHead {
        request_line,
        has_console_csrf_header,
        is_cross_site,
    }))
}

fn handle_connection(
    mut stream: TcpStream,
    cfg: &ConsoleConfig,
    host: &str,
    port: u16,
    bind_source: &str,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let head = match read_request_head(&stream) {
        Ok(Some(h)) => h,
        Ok(None) => return,
        Err(()) => {
            write_http_response(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                "text/plain; charset=utf-8",
                b"Request Header Fields Too Large",
                &[],
            );
            return;
        }
    };

    let mut parts = head.request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = raw_target.split_once('?').unwrap_or((raw_target, ""));

    // Enforce CSRF protection on all state-changing POST API endpoints.
    if method == "POST"
        && path.starts_with("/api/")
        && (head.is_cross_site || !head.has_console_csrf_header)
    {
        write_json_response(
            &mut stream,
            403,
            "Forbidden",
            &json!({
                "ok": false,
                "error": "CSRF check failed: missing X-Omega-Console: 1 header or cross-site request blocked"
            }),
        );
        return;
    }

    match (method, path) {
        ("GET", "/" | "/index.html") => {
            let html = render_console_html(cfg, host, port, bind_source);
            write_http_response(
                &mut stream,
                200,
                "OK",
                "text/html; charset=utf-8",
                html.as_bytes(),
                &[],
            );
        }
        ("GET", "/api/status") => {
            let tickets = load_approval_tickets(&cfg.state_dir);
            let pending = tickets
                .iter()
                .filter(|t| t.status == ApprovalStatus::Pending)
                .count();
            write_json_response(
                &mut stream,
                200,
                "OK",
                &json!({
                    "ok": true,
                    "engine": "rust-native",
                    "bind_host": host,
                    "bind_source": bind_source,
                    "port": port,
                    "kill_switch": kill_switch_status(&cfg.kill_switch_path),
                    "pending_approvals": pending,
                    "total_approvals": tickets.len(),
                    "active_workers": read_fleet_worker_count(&cfg.fleet_manifest),
                    "artifact_count": list_artifacts(&cfg.artifact_dir).len(),
                }),
            );
        }
        ("GET", "/api/kill-switch") => {
            write_json_response(
                &mut stream,
                200,
                "OK",
                &kill_switch_status(&cfg.kill_switch_path),
            );
        }
        ("POST", "/api/kill-switch/trip") => {
            write_json_response(
                &mut stream,
                200,
                "OK",
                &set_kill_switch(&cfg.kill_switch_path, true),
            );
        }
        ("POST", "/api/kill-switch/clear") => {
            write_json_response(
                &mut stream,
                200,
                "OK",
                &set_kill_switch(&cfg.kill_switch_path, false),
            );
        }
        ("GET", "/api/approvals") => {
            let tickets = load_approval_tickets(&cfg.state_dir);
            let pending = tickets
                .iter()
                .filter(|t| t.status == ApprovalStatus::Pending)
                .count();
            write_json_response(
                &mut stream,
                200,
                "OK",
                &json!({ "ok": true, "pending": pending, "tickets": tickets }),
            );
        }
        ("POST", p) if p.starts_with("/api/approvals/") => {
            let rest = p.trim_start_matches("/api/approvals/").trim_matches('/');
            let segs: Vec<&str> = rest.split('/').collect();
            if segs.len() == 2 && matches!(segs[1], "approve" | "deny") {
                let tid = percent_decode(segs[0]);
                let (code, reason, body) =
                    decide_approval_ticket(&cfg.state_dir, &tid, segs[1] == "approve");
                write_json_response(&mut stream, code, reason, &body);
            } else {
                write_json_response(
                    &mut stream,
                    404,
                    "Not Found",
                    &json!({ "ok": false, "error": "Not Found" }),
                );
            }
        }
        ("GET", "/api/artifacts") => {
            let items = list_artifacts(&cfg.artifact_dir);
            let artifacts: Vec<Value> = items
                .iter()
                .map(|i| {
                    json!({
                        "name": i.name,
                        "ext": i.ext,
                        "category": i.category,
                        "size_bytes": i.size_bytes,
                        "size_human": i.size_human,
                        "mtime_iso": i.mtime_iso,
                        "url": i.url,
                        "download_url": i.download_url,
                    })
                })
                .collect();
            write_json_response(
                &mut stream,
                200,
                "OK",
                &json!({
                    "ok": true,
                    "artifact_dir": cfg.artifact_dir.display().to_string(),
                    "bind_host": host,
                    "bind_source": bind_source,
                    "count": artifacts.len(),
                    "artifacts": artifacts,
                }),
            );
        }
        ("GET", p) if p.starts_with("/files/") => {
            let rel = &p["/files/".len()..];
            let Some(target) = safe_resolve_artifact(&cfg.artifact_dir, rel) else {
                write_http_response(
                    &mut stream,
                    404,
                    "Not Found",
                    "text/plain; charset=utf-8",
                    b"Not Found",
                    &[],
                );
                return;
            };
            let ext = target
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e.to_ascii_lowercase()))
                .unwrap_or_default();
            let ctype = content_type_for_ext(&ext).unwrap_or("application/octet-stream");
            let Ok(mut file) = fs::File::open(&target) else {
                write_http_response(
                    &mut stream,
                    500,
                    "Internal Server Error",
                    "text/plain; charset=utf-8",
                    b"Read Error",
                    &[],
                );
                return;
            };
            let Ok(meta) = file.metadata() else {
                write_http_response(
                    &mut stream,
                    500,
                    "Internal Server Error",
                    "text/plain; charset=utf-8",
                    b"Read Error",
                    &[],
                );
                return;
            };
            let disp_header = if query.contains("download=1") {
                target.file_name().and_then(|n| n.to_str()).map(|n| {
                    let safe = sanitize_disposition_filename(n);
                    format!("Content-Disposition: attachment; filename=\"{safe}\"")
                })
            } else {
                None
            };
            let mut extra_headers: Vec<&str> = vec![FILE_SANDBOX_CSP];
            if let Some(ref disp) = disp_header {
                extra_headers.push(disp.as_str());
            }
            if write_http_headers(&mut stream, 200, "OK", ctype, meta.len(), &extra_headers).is_ok()
            {
                let _ = io::copy(&mut file, &mut stream);
                let _ = stream.flush();
            }
        }
        _ => {
            write_http_response(
                &mut stream,
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                b"Not Found",
                &[],
            );
        }
    }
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
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn exposure_detection_classifies_bind_hosts() {
        for exposed in [
            "0.0.0.0",
            "::",
            "8.8.8.8",
            "203.0.113.5",
            "2001:4860:4860::8888",
            "example.com",
        ] {
            assert!(
                host_is_publicly_exposed(exposed),
                "{exposed} should be exposed"
            );
        }
        for private in [
            "127.0.0.1",
            "::1",
            "[::1]",
            "localhost",
            "10.1.2.3",
            "192.168.0.7",
            "172.16.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "100.100.100.100",
            "100.127.255.255",
            "fd7a:115c:a1e0::1",
            "fe80::1",
        ] {
            assert!(
                !host_is_publicly_exposed(private),
                "{private} should not be exposed"
            );
        }
        assert!(host_is_publicly_exposed("100.128.0.1"));
        assert!(host_is_publicly_exposed("100.63.255.255"));
    }

    fn http_request_with_headers(
        port: u16,
        method: &str,
        path: &str,
        extra_headers: &str,
    ) -> (u16, String, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect test server");
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra_headers}Connection: close\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).expect("write request");
        let mut raw = String::new();
        stream.read_to_string(&mut raw).expect("read response");
        let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
        let code = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (code, head.to_string(), body.to_string())
    }

    fn http_request(port: u16, method: &str, path: &str) -> (u16, String) {
        let extra = if method == "POST" {
            "X-Omega-Console: 1\r\n"
        } else {
            ""
        };
        let (code, _head, body) = http_request_with_headers(port, method, path, extra);
        (code, body)
    }

    #[test]
    fn safe_resolve_blocks_traversal_hidden_and_disallowed_extensions() {
        let root = std::env::temp_dir().join(format!(
            "omega-console-safe-{}",
            omega_cognitive_kernel::new_uuid()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("bracket.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        fs::write(root.join(".secret.json"), b"{}").unwrap();
        fs::write(root.join("run.sh"), b"echo hi").unwrap();

        assert!(safe_resolve_artifact(&root, "bracket.png").is_some());
        assert!(safe_resolve_artifact(&root, "../etc/passwd").is_none());
        assert!(safe_resolve_artifact(&root, "sub/bracket.png").is_none());
        assert!(safe_resolve_artifact(&root, ".secret.json").is_none());
        assert!(safe_resolve_artifact(&root, "run.sh").is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_bind_host_never_defaults_to_wildcard() {
        let (host, source) = resolve_bind_host("auto");
        assert_ne!(host, "0.0.0.0");
        assert_ne!(host, "::");
        assert!(matches!(source, "tailscale" | "loopback-fallback"));
    }

    #[test]
    fn embedded_http_console_handles_gallery_kill_switch_and_hitl_approvals() {
        let base = std::env::temp_dir().join(format!(
            "omega-console-http-{}",
            omega_cognitive_kernel::new_uuid()
        ));
        let artifacts = base.join("artifacts");
        let state_dir = base.join("runtime");
        fs::create_dir_all(&artifacts).unwrap();
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(artifacts.join("led_demo.svg"), b"<svg><rect/></svg>").unwrap();

        let store = ApprovalStore::open(state_dir.join("approvals.json")).unwrap();
        let ticket = store
            .create_ticket(
                omega_cognitive_kernel::new_uuid(),
                omega_cognitive_kernel::new_uuid(),
                "sandbox-mcp",
                "sandbox_gui_action",
                json!({"key": "ctrl+alt+del"}),
                "Destructive key requires HITL",
                600,
            )
            .unwrap();

        let cfg = Arc::new(ConsoleConfig {
            artifact_dir: artifacts.clone(),
            state_dir: state_dir.clone(),
            kill_switch_path: state_dir.join("KILL_SWITCH"),
            fleet_manifest: base.join("fleet.json"),
            bind: "127.0.0.1".to_string(),
            port: 0,
            dry_run: false,
        });

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv_cfg = Arc::clone(&cfg);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                handle_connection(stream, &srv_cfg, "127.0.0.1", port, "loopback-fallback");
            }
        });

        let (code, html) = http_request(port, "GET", "/");
        assert_eq!(code, 200);
        assert!(html.contains("led_demo.svg"));
        assert!(html.contains("sandbox-mcp/sandbox_gui_action"));

        let (code, body) = http_request(port, "POST", "/api/kill-switch/trip");
        assert_eq!(code, 200);
        assert!(serde_json::from_str::<Value>(&body).unwrap()["active"] == json!(true));
        assert!(cfg.kill_switch_path.exists());

        let (code, body) = http_request(port, "POST", "/api/kill-switch/clear");
        assert_eq!(code, 200);
        assert!(serde_json::from_str::<Value>(&body).unwrap()["active"] == json!(false));

        let approve_path = format!("/api/approvals/{}/approve", ticket.ticket_id);
        let (code, body) = http_request(port, "POST", &approve_path);
        assert_eq!(code, 200);
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap()["ticket"]["status"],
            json!("approved")
        );

        // Replay must return 409 Conflict.
        let (code, _) = http_request(port, "POST", &approve_path);
        assert_eq!(code, 409);

        let (code, _) = http_request(port, "GET", "/files/..%2Fetc%2Fpasswd");
        assert_eq!(code, 404);

        // CSRF protection: POST without X-Omega-Console: 1 or with Sec-Fetch-Site: cross-site must fail with 403.
        let (code, _, _) = http_request_with_headers(port, "POST", "/api/kill-switch/trip", "");
        assert_eq!(code, 403);
        let (code, _, _) = http_request_with_headers(
            port,
            "POST",
            "/api/kill-switch/trip",
            "X-Omega-Console: 1\r\nSec-Fetch-Site: cross-site\r\n",
        );
        assert_eq!(code, 403);

        // Oversized header line must be rejected with 431.
        let huge = format!("X-Pad: {}\r\n", "a".repeat(MAX_HEADER_LINE_BYTES + 64));
        let (code, _, _) = http_request_with_headers(port, "GET", "/api/status", &huge);
        assert_eq!(code, 431);

        // /files/* must emit CSP sandbox + nosniff headers.
        let (code, head, svg) = http_request_with_headers(port, "GET", "/files/led_demo.svg", "");
        assert_eq!(code, 200);
        assert!(svg.contains("<svg>"));
        assert!(head.contains("Content-Security-Policy: default-src 'none'; sandbox"));
        assert!(head.contains("X-Content-Type-Options: nosniff"));

        assert_eq!(
            sanitize_disposition_filename("bad\"name\r\n.svg"),
            "badname.svg"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn console_html_avoids_inline_js_string_injection_on_artifact_names() {
        let base = std::env::temp_dir().join(format!("omega-console-xss-{}", std::process::id()));
        let artifacts = base.join("artifacts");
        let state = base.join("state");
        fs::create_dir_all(&artifacts).unwrap();
        fs::create_dir_all(&state).unwrap();

        let payload_name = "a'),alert(1),('b.png";
        fs::write(artifacts.join(payload_name), b"png-bytes").unwrap();

        let cfg = ConsoleConfig {
            artifact_dir: artifacts,
            state_dir: state.clone(),
            kill_switch_path: state.join("KILL_SWITCH"),
            fleet_manifest: state.join("fleet.json"),
            bind: "127.0.0.1".into(),
            port: 18799,
            dry_run: true,
        };
        let html = render_console_html(&cfg, "127.0.0.1", 18799, "explicit");
        assert!(
            !html.contains("onclick=\"openLightbox("),
            "filename must never be interpolated into inline JS onclick"
        );
        assert!(html.contains("onclick=\"openLightboxEl(this)\""));
        assert!(html.contains("data-name=\"a&#39;),alert(1),(&#39;b.png\""));

        let _ = fs::remove_dir_all(&base);
    }
}
