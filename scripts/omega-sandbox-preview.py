#!/usr/bin/env python3
"""Unified, zero-dependency Tailscale mobile console for Omega Cognitive Kernel (v5.0 Phase 4).

Combines three mobile-first control-plane capabilities over Tailscale (or 127.0.0.1 fallback):
1. **Emergency Kill Switch (One-Tap Abort / Resume)**: Trips or clears the file-based kill switch
   read by `omega-kernel sandbox mcp` and the Dual-Brain runner.
2. **Mobile One-Tap HITL Approvals**: Lists pending tickets from `<state-dir>/approvals.json`
   (schema-compatible with Rust `ApprovalStore`) and lets operators approve or deny in one tap.
3. **3D / PCB / Video Artifact Gallery**: Mobile-first responsive viewer for OpenSCAD renders
   (.png/.stl/.scad), KiCad PCB exports (.svg/.json/.kicad_pcb), and X11 video replays (.mp4),
   with strict path-traversal and extension allowlist protection.
"""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
import html
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import mimetypes
import os
from pathlib import Path
import shutil
import subprocess
import time
from typing import Any
from urllib.parse import quote, unquote, urlparse

DEFAULT_ARTIFACT_DIR = Path("reports/sandbox-artifacts")
DEFAULT_STATE_DIR = Path(".omega-runtime")
DEFAULT_KILL_SWITCH = DEFAULT_STATE_DIR / "KILL_SWITCH"
DEFAULT_FLEET_MANIFEST = Path(".omega-panel/fleet.json")
DEFAULT_PORT = 8787

ALLOWED_EXTENSIONS: dict[str, str] = {
    ".png": "image/png",
    ".jpg": "image/jpeg",
    ".jpeg": "image/jpeg",
    ".gif": "image/gif",
    ".svg": "image/svg+xml",
    ".json": "application/json; charset=utf-8",
    ".stl": "model/stl",
    ".scad": "text/plain; charset=utf-8",
    ".kicad_pcb": "text/plain; charset=utf-8",
    ".mp4": "video/mp4",
    ".webm": "video/webm",
    ".txt": "text/plain; charset=utf-8",
    ".log": "text/plain; charset=utf-8",
}

CATEGORY_BY_EXT: dict[str, str] = {
    ".png": "cad",
    ".jpg": "cad",
    ".jpeg": "cad",
    ".gif": "cad",
    ".stl": "cad",
    ".scad": "cad",
    ".svg": "pcb",
    ".json": "pcb",
    ".kicad_pcb": "pcb",
    ".mp4": "video",
    ".webm": "video",
    ".txt": "other",
    ".log": "other",
}


def detect_tailscale_ip() -> str | None:
    """Returns the first Tailscale IPv4 address if `tailscale` CLI is connected."""
    if not shutil.which("tailscale"):
        return None
    try:
        proc = subprocess.run(
            ["tailscale", "ip", "-4"],
            capture_output=True,
            text=True,
            timeout=3,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if proc.returncode != 0:
        return None
    for line in proc.stdout.splitlines():
        ip = line.strip()
        if ip and "." in ip:
            return ip
    return None


def resolve_bind_host(bind_arg: str) -> tuple[str, str]:
    """Resolves `--bind` into `(host, source_label)` without accidental public exposure."""
    raw = bind_arg.strip()
    if raw.lower() == "auto":
        ts_ip = detect_tailscale_ip()
        if ts_ip:
            return ts_ip, "tailscale"
        return "127.0.0.1", "loopback-fallback"
    return raw, "explicit"


def safe_resolve_artifact(root: Path, requested_name: str) -> Path | None:
    """Fail-closed path resolver: allows only regular allowlisted files inside `root`."""
    cleaned = unquote(requested_name).lstrip("/")
    if not cleaned or "/" in cleaned or "\\" in cleaned or cleaned.startswith("."):
        return None
    ext = Path(cleaned).suffix.lower()
    if ext not in ALLOWED_EXTENSIONS:
        return None
    root_resolved = root.resolve()
    candidate = (root_resolved / cleaned).resolve()
    try:
        candidate.relative_to(root_resolved)
    except ValueError:
        return None
    if not candidate.is_file():
        return None
    return candidate


def format_bytes(size: int) -> str:
    if size < 1024:
        return f"{size} B"
    if size < 1024 * 1024:
        return f"{size / 1024:.1f} KB"
    return f"{size / (1024 * 1024):.2f} MB"


def _now_ms() -> int:
    return int(time.time() * 1000)


def _approvals_path(state_dir: Path) -> Path:
    return state_dir / "approvals.json"


def load_approvals(state_dir: Path) -> list[dict[str, Any]]:
    """Loads HITL approval tickets from `<state_dir>/approvals.json` (Rust ApprovalStore schema)."""
    path = _approvals_path(state_dir)
    if not path.is_file():
        return []
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return []
    tickets_map = raw.get("tickets") if isinstance(raw, dict) else None
    if not isinstance(tickets_map, dict):
        return []
    now = _now_ms()
    tickets: list[dict[str, Any]] = []
    for ticket in tickets_map.values():
        if not isinstance(ticket, dict):
            continue
        item = dict(ticket)
        if item.get("status") == "pending" and isinstance(item.get("expires_at_ms"), int):
            if now > item["expires_at_ms"]:
                item["status"] = "expired"
        tickets.append(item)
    tickets.sort(key=lambda t: (t.get("status") != "pending", -int(t.get("created_at_ms") or 0)))
    return tickets


def decide_approval(
    state_dir: Path,
    ticket_id: str,
    *,
    approve: bool,
    actor: str = "mobile-operator",
    note: str | None = None,
) -> tuple[HTTPStatus, dict[str, Any]]:
    """Atomically approves or denies a pending HITL ticket in `<state_dir>/approvals.json`."""
    tid = ticket_id.strip()
    if not tid or "/" in tid or "\\" in tid:
        return HTTPStatus.BAD_REQUEST, {"ok": False, "error": "invalid ticket_id"}
    path = _approvals_path(state_dir)
    if not path.is_file():
        return HTTPStatus.NOT_FOUND, {"ok": False, "error": f"approval ticket '{tid}' not found"}
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return HTTPStatus.INTERNAL_SERVER_ERROR, {"ok": False, "error": str(exc)}
    tickets_map = raw.get("tickets") if isinstance(raw, dict) else None
    if not isinstance(tickets_map, dict) or tid not in tickets_map:
        return HTTPStatus.NOT_FOUND, {"ok": False, "error": f"approval ticket '{tid}' not found"}

    ticket = tickets_map[tid]
    now = _now_ms()
    if ticket.get("status") == "pending" and isinstance(ticket.get("expires_at_ms"), int):
        if now > ticket["expires_at_ms"]:
            ticket["status"] = "expired"
            ticket["decided_at_ms"] = now
            ticket["decided_by"] = "system:ttl"
            _atomic_write_json(path, raw)
            return HTTPStatus.CONFLICT, {"ok": False, "error": "ticket expired", "ticket": ticket}

    if ticket.get("status") != "pending":
        return HTTPStatus.CONFLICT, {
            "ok": False,
            "error": f"ticket already {ticket.get('status')}",
            "ticket": ticket,
        }

    ticket["status"] = "approved" if approve else "denied"
    ticket["decided_at_ms"] = now
    ticket["decided_by"] = actor
    if note:
        ticket["decision_note"] = note
    _atomic_write_json(path, raw)
    return HTTPStatus.OK, {"ok": True, "ticket": ticket}


def _atomic_write_json(path: Path, payload: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(f".tmp.{os.getpid()}")
    tmp.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    tmp.replace(path)


def kill_switch_status(kill_switch_path: Path) -> dict[str, Any]:
    active = kill_switch_path.exists()
    reason = ""
    if active:
        try:
            reason = kill_switch_path.read_text(encoding="utf-8", errors="replace").strip()[:200]
        except OSError:
            reason = ""
    return {
        "ok": True,
        "active": active,
        "path": str(kill_switch_path),
        "reason": reason,
    }


def set_kill_switch(kill_switch_path: Path, *, active: bool, reason: str = "mobile-console") -> dict[str, Any]:
    if active:
        kill_switch_path.parent.mkdir(parents=True, exist_ok=True)
        ts = datetime.now(timezone.utc).isoformat()
        kill_switch_path.write_text(f"TRIPPED at {ts} by {reason}\n", encoding="utf-8")
    else:
        if kill_switch_path.exists():
            kill_switch_path.unlink()
    return kill_switch_status(kill_switch_path)


def read_fleet_worker_count(manifest_path: Path) -> int:
    if not manifest_path.is_file():
        return 0
    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
        workers = data.get("workers") if isinstance(data, dict) else []
        return len(workers) if isinstance(workers, list) else 0
    except (OSError, json.JSONDecodeError):
        return 0


def list_artifacts(root: Path) -> list[dict[str, Any]]:
    """Lists previewable artifacts sorted newest-first."""
    if not root.exists() or not root.is_dir():
        return []
    items: list[dict[str, Any]] = []
    root_resolved = root.resolve()
    for entry in root_resolved.iterdir():
        if not entry.is_file() or entry.name.startswith("."):
            continue
        ext = entry.suffix.lower()
        if ext not in ALLOWED_EXTENSIONS:
            continue
        try:
            stat = entry.stat()
        except OSError:
            continue
        item: dict[str, Any] = {
            "name": entry.name,
            "ext": ext,
            "category": CATEGORY_BY_EXT.get(ext, "other"),
            "size_bytes": stat.st_size,
            "size_human": format_bytes(stat.st_size),
            "mtime_epoch": stat.st_mtime,
            "mtime_iso": datetime.fromtimestamp(stat.st_mtime, tz=timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC"),
            "url": f"/files/{quote(entry.name)}",
            "download_url": f"/files/{quote(entry.name)}?download=1",
        }
        if ext == ".json" and stat.st_size <= 65536:
            try:
                raw_json = json.loads(entry.read_text(encoding="utf-8", errors="replace"))
                if isinstance(raw_json, dict):
                    item["json_summary"] = {
                        k: raw_json[k]
                        for k in ("backend", "kicad_version", "net_count", "track_count", "footprint_count", "violations")
                        if k in raw_json
                    }
                    item["json_preview"] = json.dumps(raw_json, ensure_ascii=False, indent=2)[:1200]
            except json.JSONDecodeError:
                pass
        elif ext in {".scad", ".kicad_pcb", ".txt", ".log"} and stat.st_size <= 32768:
            item["text_preview"] = entry.read_text(encoding="utf-8", errors="replace")[:900]
        items.append(item)
    items.sort(key=lambda x: (-x["mtime_epoch"], x["name"]))
    return items


def render_gallery_html(
    root: Path,
    host: str,
    port: int,
    bind_source: str,
    *,
    state_dir: Path = DEFAULT_STATE_DIR,
    kill_switch_path: Path | None = None,
    fleet_manifest: Path = DEFAULT_FLEET_MANIFEST,
) -> str:
    """Renders a self-contained, mobile-first Tailscale console HTML page (zero external CDNs)."""
    ks_path = kill_switch_path or (state_dir / "KILL_SWITCH")
    ks = kill_switch_status(ks_path)
    approvals = load_approvals(state_dir)
    pending_approvals = [t for t in approvals if t.get("status") == "pending"]
    fleet_workers = read_fleet_worker_count(fleet_manifest)

    items = list_artifacts(root)
    total_bytes = sum(i["size_bytes"] for i in items)
    cad_count = sum(1 for i in items if i["category"] == "cad")
    pcb_count = sum(1 for i in items if i["category"] == "pcb")
    vid_count = sum(1 for i in items if i["category"] == "video")

    approval_cards: list[str] = []
    for t in pending_approvals:
        tid = html.escape(str(t.get("ticket_id", "")))
        tool_label = html.escape(f"{t.get('server', 'mcp')}/{t.get('tool', 'action')}")
        reason = html.escape(str(t.get("reason", "High-risk action awaiting human approval")))
        approval_cards.append(
            f"""<div class="hitl-card" id="ticket-{tid}">
  <div class="hitl-head">
    <span class="badge warn">待审批 HITL</span>
    <span class="meta">{tid[:8]}…</span>
  </div>
  <div class="fname">{tool_label}</div>
  <div class="hitl-reason">{reason}</div>
  <div class="card-actions">
    <button class="btn approve" onclick="decideTicket('{tid}', 'approve')">批准执行</button>
    <button class="btn deny" onclick="decideTicket('{tid}', 'deny')">拒绝拦截</button>
  </div>
</div>"""
        )
    hitl_section_body = (
        "\n".join(approval_cards)
        if approval_cards
        else '<div class="hitl-empty">当前无待审批的高危操作票据（系统处于安全放行状态）。</div>'
    )

    cards_html: list[str] = []
    for item in items:
        name_esc = html.escape(item["name"])
        ext = item["ext"]
        cat = item["category"]
        url = item["url"]
        dl_url = item["download_url"]
        meta = f"{html.escape(item['size_human'])} · {html.escape(item['mtime_iso'])}"

        if ext in {".png", ".jpg", ".jpeg", ".gif"}:
            media = (
                f'<div class="media-box dark-mat" onclick="openLightbox(\'{url}\', \'{name_esc}\', false)">'
                f'<img src="{url}" alt="{name_esc}" loading="lazy">'
                f"</div>"
            )
            badge = '<span class="badge cad">3D 渲染图</span>'
        elif ext == ".svg":
            media = (
                f'<div class="media-box light-mat" onclick="openLightbox(\'{url}\', \'{name_esc}\', true)">'
                f'<img src="{url}" alt="{name_esc}" loading="lazy">'
                f"</div>"
            )
            badge = '<span class="badge pcb">PCB 矢量图</span>'
        elif ext in {".mp4", ".webm"}:
            media = (
                f'<div class="media-box dark-mat">'
                f'<video controls playsinline preload="metadata" src="{url}"></video>'
                f"</div>"
            )
            badge = '<span class="badge video">沙箱录像</span>'
        elif ext == ".json":
            summary = item.get("json_summary") or {}
            pills = "".join(
                f'<span class="kv"><b>{html.escape(str(k))}</b>: {html.escape(str(v))}</span>'
                for k, v in summary.items()
            )
            preview = html.escape(item.get("json_preview", "{}"))
            media = (
                f'<div class="code-box">'
                f'<div class="kv-row">{pills}</div>'
                f"<pre>{preview}</pre>"
                f"</div>"
            )
            badge = '<span class="badge pcb">DRC / 报告</span>'
        elif ext == ".stl":
            media = '<div class="empty-box">📦 3D STL 模型文件（点击下方下载到本地切片或 3D 查看器打开）</div>'
            badge = '<span class="badge cad">3D 模型</span>'
        else:
            preview = html.escape(item.get("text_preview", ""))
            media = f'<div class="code-box"><pre>{preview or "(源码文件)"}</pre></div>'
            badge = '<span class="badge other">工程源码</span>'

        cards_html.append(
            f"""<article class="card" data-cat="{cat}">
  <div class="card-head">
    {badge}
    <span class="meta">{meta}</span>
  </div>
  <div class="fname">{name_esc}</div>
  {media}
  <div class="card-actions">
    <a class="btn" href="{url}" target="_blank" rel="noopener">新窗口打开</a>
    <a class="btn primary" href="{dl_url}">下载原文件</a>
  </div>
</article>"""
        )

    body_content = (
        "\n".join(cards_html)
        if cards_html
        else '<div class="empty-state">成品目录暂时为空。跑一次 3D 建模或 PCB 导出预设后点右上角刷新即可查看。</div>'
    )
    access_url = html.escape(f"http://{host}:{port}/")
    root_label = html.escape(str(root))
    bind_label = html.escape(bind_source)
    ks_banner_cls = "ks-banner tripped" if ks["active"] else "ks-banner armed"
    ks_title = "紧急熔断已激活（所有沙箱高危调用已冻结）" if ks["active"] else "紧急熔断待命（沙箱控制面正常运行）"
    ks_btn_label = "解除熔断恢复运行" if ks["active"] else "一键紧急熔断 (ABORT)"
    ks_action = "clear" if ks["active"] else "trip"

    return f"""<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>Omega v5.0 Tailscale 移动控制台</title>
<style>
  :root {{
    --bg: #0b1020; --card: #141b33; --border: #253055;
    --text: #eef2ff; --muted: #9aa7cc; --accent: #5b8cff;
    --cad: #38bdf8; --pcb: #34d399; --video: #f472b6;
    --danger: #ef4444; --ok: #10b981; --warn: #f59e0b;
  }}
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    background: var(--bg); color: var(--text); padding: 14px 14px 40px;
  }}
  header, .panel-box {{
    max-width: 960px; margin: 0 auto 14px;
    background: var(--card); border: 1px solid var(--border);
    border-radius: 16px; padding: 16px;
  }}
  .top-row {{ display: flex; justify-content: space-between; align-items: center; gap: 10px; flex-wrap: wrap; }}
  h1 {{ margin: 0; font-size: 1.2rem; letter-spacing: 0.2px; }}
  h2 {{ margin: 0 0 10px; font-size: 1rem; }}
  .sub {{ color: var(--muted); font-size: 0.84rem; margin-top: 6px; word-break: break-all; }}
  .stats {{ display: flex; gap: 10px; flex-wrap: wrap; margin-top: 10px; font-size: 0.82rem; color: var(--muted); }}
  .stats span {{ background: #0f162b; border: 1px solid var(--border); padding: 4px 10px; border-radius: 999px; }}
  .ks-banner {{
    max-width: 960px; margin: 0 auto 14px; border-radius: 16px; padding: 14px 16px;
    display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap;
  }}
  .ks-banner.armed {{ background: rgba(16,185,129,0.12); border: 1px solid rgba(16,185,129,0.45); }}
  .ks-banner.tripped {{ background: rgba(239,68,68,0.18); border: 1px solid rgba(239,68,68,0.65); }}
  .ks-btn {{
    border: none; border-radius: 10px; padding: 9px 16px; font-size: 0.88rem;
    font-weight: 700; cursor: pointer; color: #fff;
  }}
  .ks-banner.armed .ks-btn {{ background: var(--danger); }}
  .ks-banner.tripped .ks-btn {{ background: var(--ok); }}
  .hitl-grid {{ display: grid; grid-template-columns: repeat(auto-fill, minmax(280px, 1fr)); gap: 12px; }}
  .hitl-card {{
    background: #0f162b; border: 1px solid rgba(245,158,11,0.45);
    border-radius: 14px; padding: 12px; display: flex; flex-direction: column; gap: 8px;
  }}
  .hitl-head {{ display: flex; justify-content: space-between; align-items: center; }}
  .hitl-reason {{ font-size: 0.82rem; color: var(--muted); }}
  .hitl-empty {{ font-size: 0.85rem; color: var(--muted); }}
  .filters {{
    max-width: 960px; margin: 0 auto 14px;
    display: flex; gap: 8px; flex-wrap: wrap;
  }}
  .pill {{
    background: var(--card); color: var(--text); border: 1px solid var(--border);
    padding: 7px 14px; border-radius: 999px; font-size: 0.86rem; cursor: pointer;
  }}
  .pill.active {{ background: var(--accent); border-color: var(--accent); color: #fff; font-weight: 600; }}
  .grid {{
    max-width: 960px; margin: 0 auto;
    display: grid; grid-template-columns: repeat(auto-fill, minmax(300px, 1fr)); gap: 14px;
  }}
  .card {{
    background: var(--card); border: 1px solid var(--border);
    border-radius: 16px; padding: 14px; display: flex; flex-direction: column; gap: 10px;
  }}
  .card.hidden {{ display: none; }}
  .card-head {{ display: flex; justify-content: space-between; align-items: center; gap: 8px; flex-wrap: wrap; }}
  .badge {{ font-size: 0.74rem; padding: 3px 9px; border-radius: 999px; font-weight: 600; }}
  .badge.cad {{ background: rgba(56,189,248,0.16); color: var(--cad); }}
  .badge.pcb {{ background: rgba(52,211,153,0.16); color: var(--pcb); }}
  .badge.video {{ background: rgba(244,114,182,0.16); color: var(--video); }}
  .badge.warn {{ background: rgba(245,158,11,0.18); color: var(--warn); }}
  .badge.other {{ background: rgba(154,167,204,0.16); color: var(--muted); }}
  .meta {{ color: var(--muted); font-size: 0.76rem; }}
  .fname {{ font-size: 0.92rem; font-weight: 600; word-break: break-all; }}
  .media-box {{
    border-radius: 12px; overflow: hidden; border: 1px solid var(--border);
    display: flex; align-items: center; justify-content: center; min-height: 180px; cursor: zoom-in;
  }}
  .dark-mat {{ background: #090d1a; }}
  .light-mat {{
    background: #f8fafc;
    background-image: radial-gradient(#cbd5e1 1px, transparent 1px);
    background-size: 14px 14px;
    padding: 12px;
  }}
  .media-box img {{ width: 100%; max-height: 280px; object-fit: contain; display: block; }}
  .media-box video {{ width: 100%; max-height: 280px; display: block; }}
  .code-box {{
    background: #0a0f1f; border: 1px solid var(--border); border-radius: 12px; padding: 10px;
    overflow-x: auto;
  }}
  .code-box pre {{ margin: 6px 0 0; font-size: 0.76rem; color: #dbeafe; white-space: pre-wrap; word-break: break-word; }}
  .kv-row {{ display: flex; gap: 6px; flex-wrap: wrap; }}
  .kv {{ background: #16213e; border: 1px solid var(--border); border-radius: 8px; padding: 3px 8px; font-size: 0.75rem; }}
  .empty-box {{
    background: #0f162b; border: 1px dashed var(--border); border-radius: 12px;
    padding: 20px 12px; color: var(--muted); font-size: 0.84rem; text-align: center;
  }}
  .empty-state {{
    grid-column: 1 / -1; background: var(--card); border: 1px dashed var(--border);
    border-radius: 16px; padding: 36px 20px; text-align: center; color: var(--muted);
  }}
  .card-actions {{ display: flex; gap: 8px; margin-top: auto; }}
  .btn {{
    flex: 1; text-align: center; text-decoration: none; font-size: 0.84rem;
    padding: 8px 10px; border-radius: 10px; border: 1px solid var(--border);
    color: var(--text); background: #0f162b; cursor: pointer;
  }}
  .btn.primary {{ background: var(--accent); border-color: var(--accent); color: #fff; font-weight: 600; }}
  .btn.approve {{ background: var(--ok); border-color: var(--ok); color: #fff; font-weight: 700; }}
  .btn.deny {{ background: var(--danger); border-color: var(--danger); color: #fff; font-weight: 700; }}
  .refresh-btn {{
    background: var(--accent); color: #fff; border: none; border-radius: 10px;
    padding: 8px 14px; font-size: 0.86rem; font-weight: 600; cursor: pointer;
  }}
  #lightbox {{
    position: fixed; inset: 0; background: rgba(5, 8, 18, 0.92);
    display: none; flex-direction: column; align-items: center; justify-content: center;
    padding: 16px; z-index: 999;
  }}
  #lightbox.open {{ display: flex; }}
  #lightbox-img {{ max-width: 96vw; max-height: 82vh; object-fit: contain; border-radius: 10px; }}
  #lightbox-img.light {{ background: #f8fafc; padding: 12px; }}
  #lightbox-cap {{ color: var(--text); margin-top: 10px; font-size: 0.88rem; word-break: break-all; text-align: center; }}
</style>
</head>
<body>
<header>
  <div class="top-row">
    <h1>Omega v5.0 移动控制台与成品预览</h1>
    <button class="refresh-btn" onclick="location.reload()">刷新状态</button>
  </div>
  <div class="sub">访问地址：{access_url}（{bind_label}） · 成品目录：{root_label}</div>
  <div class="stats">
    <span>沙箱车队 {fleet_workers}</span>
    <span>待审批 {len(pending_approvals)}</span>
    <span>成品 {len(items)} ({html.escape(format_bytes(total_bytes))})</span>
    <span>3D {cad_count}</span>
    <span>PCB {pcb_count}</span>
    <span>录像 {vid_count}</span>
  </div>
</header>

<section class="{ks_banner_cls}" id="kill-switch-banner">
  <div>
    <strong>{ks_title}</strong>
    <div class="sub" style="margin-top:4px;">熔断文件：{html.escape(str(ks_path))}</div>
  </div>
  <button class="ks-btn" onclick="toggleKillSwitch('{ks_action}')">{ks_btn_label}</button>
</section>

<section class="panel-box" id="hitl-panel">
  <h2>待审批 HITL 票据（{len(pending_approvals)}）</h2>
  <div class="hitl-grid">
    {hitl_section_body}
  </div>
</section>

<div class="filters">
  <button class="pill active" onclick="filterCards('all', this)">全部 ({len(items)})</button>
  <button class="pill" onclick="filterCards('cad', this)">3D 渲染与模型 ({cad_count})</button>
  <button class="pill" onclick="filterCards('pcb', this)">PCB 与校验 ({pcb_count})</button>
  <button class="pill" onclick="filterCards('video', this)">沙箱录像 ({vid_count})</button>
</div>

<main class="grid">
  {body_content}
</main>

<div id="lightbox" onclick="closeLightbox()">
  <img id="lightbox-img" src="" alt="">
  <div id="lightbox-cap"></div>
</div>

<script>
async function toggleKillSwitch(action) {{
  const msg = action === 'trip' ? '确认立即触发紧急熔断并冻结所有沙箱调用？' : '确认解除紧急熔断并恢复运行？';
  if (!confirm(msg)) return;
  const resp = await fetch('/api/kill-switch/' + action, {{ method: 'POST' }});
  if (resp.ok) location.reload();
}}
async function decideTicket(ticketId, action) {{
  const resp = await fetch('/api/approvals/' + encodeURIComponent(ticketId) + '/' + action, {{ method: 'POST' }});
  if (resp.ok) location.reload();
  else alert('审批操作失败: ' + resp.status);
}}
function filterCards(cat, btn) {{
  document.querySelectorAll('.pill').forEach(p => p.classList.remove('active'));
  btn.classList.add('active');
  document.querySelectorAll('.card').forEach(c => {{
    c.classList.toggle('hidden', cat !== 'all' && c.dataset.cat !== cat);
  }});
}}
function openLightbox(url, name, lightBg) {{
  const lb = document.getElementById('lightbox');
  const img = document.getElementById('lightbox-img');
  img.src = url;
  img.className = lightBg ? 'light' : '';
  document.getElementById('lightbox-cap').textContent = name + '（轻点空白处关闭）';
  lb.classList.add('open');
}}
function closeLightbox() {{
  document.getElementById('lightbox').classList.remove('open');
}}
</script>
</body>
</html>
"""


def make_handler(
    root: Path,
    host: str,
    port: int,
    bind_source: str,
    *,
    state_dir: Path = DEFAULT_STATE_DIR,
    kill_switch_path: Path | None = None,
    fleet_manifest: Path = DEFAULT_FLEET_MANIFEST,
) -> type[BaseHTTPRequestHandler]:
    ks_path = kill_switch_path or (state_dir / "KILL_SWITCH")

    class PreviewHandler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
            return

        def _send_bytes(
            self,
            payload: bytes,
            content_type: str,
            status: HTTPStatus = HTTPStatus.OK,
            extra_headers: dict[str, str] | None = None,
        ) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Cache-Control", "no-store")
            if extra_headers:
                for k, v in extra_headers.items():
                    self.send_header(k, v)
            self.end_headers()
            self.wfile.write(payload)

        def _send_json(self, obj: Any, status: HTTPStatus = HTTPStatus.OK) -> None:
            payload = json.dumps(obj, ensure_ascii=False, indent=2).encode("utf-8")
            self._send_bytes(payload, "application/json; charset=utf-8", status)

        def do_GET(self) -> None:  # noqa: N802
            parsed = urlparse(self.path)
            path = parsed.path

            if path in {"/", "/index.html"}:
                page = render_gallery_html(
                    root,
                    host,
                    port,
                    bind_source,
                    state_dir=state_dir,
                    kill_switch_path=ks_path,
                    fleet_manifest=fleet_manifest,
                ).encode("utf-8")
                self._send_bytes(page, "text/html; charset=utf-8")
                return

            if path == "/api/status":
                approvals = load_approvals(state_dir)
                pending = sum(1 for t in approvals if t.get("status") == "pending")
                self._send_json(
                    {
                        "ok": True,
                        "bind_host": host,
                        "bind_source": bind_source,
                        "port": port,
                        "kill_switch": kill_switch_status(ks_path),
                        "pending_approvals": pending,
                        "total_approvals": len(approvals),
                        "active_workers": read_fleet_worker_count(fleet_manifest),
                        "artifact_count": len(list_artifacts(root)),
                    }
                )
                return

            if path == "/api/kill-switch":
                self._send_json(kill_switch_status(ks_path))
                return

            if path == "/api/approvals":
                approvals = load_approvals(state_dir)
                self._send_json(
                    {
                        "ok": True,
                        "pending": sum(1 for t in approvals if t.get("status") == "pending"),
                        "tickets": approvals,
                    }
                )
                return

            if path == "/api/artifacts":
                items = list_artifacts(root)
                self._send_json(
                    {
                        "ok": True,
                        "artifact_dir": str(root),
                        "bind_host": host,
                        "bind_source": bind_source,
                        "count": len(items),
                        "artifacts": items,
                    }
                )
                return

            if path.startswith("/files/"):
                rel = path[len("/files/") :]
                target = safe_resolve_artifact(root, rel)
                if target is None:
                    self._send_bytes(b"Not Found", "text/plain; charset=utf-8", HTTPStatus.NOT_FOUND)
                    return
                ext = target.suffix.lower()
                ctype = ALLOWED_EXTENSIONS.get(ext) or mimetypes.guess_type(target.name)[0] or "application/octet-stream"
                extra: dict[str, str] = {}
                if "download=1" in parsed.query:
                    extra["Content-Disposition"] = f'attachment; filename="{target.name}"'
                self._send_bytes(target.read_bytes(), ctype, HTTPStatus.OK, extra)
                return

            self._send_bytes(b"Not Found", "text/plain; charset=utf-8", HTTPStatus.NOT_FOUND)

        def do_POST(self) -> None:  # noqa: N802
            parsed = urlparse(self.path)
            path = parsed.path

            if path == "/api/kill-switch/trip":
                self._send_json(set_kill_switch(ks_path, active=True, reason="mobile-tailscale-console"))
                return

            if path == "/api/kill-switch/clear":
                self._send_json(set_kill_switch(ks_path, active=False, reason="mobile-tailscale-console"))
                return

            if path.startswith("/api/approvals/"):
                rest = path[len("/api/approvals/") :].strip("/")
                parts = rest.split("/")
                if len(parts) == 2 and parts[1] in {"approve", "deny"}:
                    ticket_id = unquote(parts[0])
                    status_code, body = decide_approval(
                        state_dir,
                        ticket_id,
                        approve=(parts[1] == "approve"),
                    )
                    self._send_json(body, status_code)
                    return

            self._send_json({"ok": False, "error": "Not Found"}, HTTPStatus.NOT_FOUND)

    return PreviewHandler


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Unified Tailscale mobile console (HITL approvals + kill switch + artifact gallery)."
    )
    parser.add_argument(
        "--dir",
        default=str(DEFAULT_ARTIFACT_DIR),
        help="Artifact directory to serve (default: reports/sandbox-artifacts)",
    )
    parser.add_argument(
        "--state-dir",
        default=str(DEFAULT_STATE_DIR),
        help="Runtime state directory containing approvals.json (default: .omega-runtime)",
    )
    parser.add_argument(
        "--kill-switch",
        default="",
        help="Optional kill-switch file path (default: <state-dir>/KILL_SWITCH)",
    )
    parser.add_argument(
        "--manifest",
        default=str(DEFAULT_FLEET_MANIFEST),
        help="Fleet manifest JSON path (default: .omega-panel/fleet.json)",
    )
    parser.add_argument(
        "--bind",
        default="auto",
        help="Bind host: 'auto' (Tailscale IPv4 or 127.0.0.1 fallback) or explicit IP",
    )
    parser.add_argument(
        "--port",
        type=int,
        default=DEFAULT_PORT,
        help=f"TCP port to listen on (default: {DEFAULT_PORT})",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print resolved bind address, kill-switch, approval, and artifact summary as JSON without starting server",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_arg_parser().parse_args(argv)
    root = Path(args.dir)
    root.mkdir(parents=True, exist_ok=True)
    state_dir = Path(args.state_dir)
    ks_path = Path(args.kill_switch) if args.kill_switch else (state_dir / "KILL_SWITCH")
    manifest_path = Path(args.manifest)
    host, bind_source = resolve_bind_host(args.bind)
    items = list_artifacts(root)
    approvals = load_approvals(state_dir)
    info = {
        "ok": True,
        "url": f"http://{host}:{args.port}/",
        "bind_host": host,
        "bind_source": bind_source,
        "port": args.port,
        "artifact_dir": str(root.resolve()),
        "artifact_count": len(items),
        "state_dir": str(state_dir.resolve()),
        "pending_approvals": sum(1 for t in approvals if t.get("status") == "pending"),
        "kill_switch_active": ks_path.exists(),
        "public_exposure": host in {"0.0.0.0", "::"},
    }
    print(json.dumps(info, ensure_ascii=False, indent=2), flush=True)
    if args.dry_run:
        return 0
    server = ThreadingHTTPServer(
        (host, args.port),
        make_handler(
            root,
            host,
            args.port,
            bind_source,
            state_dir=state_dir,
            kill_switch_path=ks_path,
            fleet_manifest=manifest_path,
        ),
    )
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
