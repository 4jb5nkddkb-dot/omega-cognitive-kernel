#!/usr/bin/env python3
"""Lightweight, zero-dependency Tailscale mobile web preview for Omega sandbox artifacts.

Design goals:
- Pure Python stdlib (zero external packages, works offline over Tailscale).
- Security-first binding: defaults to `--bind auto`, which binds to the local
  Tailscale IPv4 (`100.x.y.z`) when available or falls back to `127.0.0.1`
  (never exposes `0.0.0.0` to the public internet unless explicitly requested).
- Strict path-traversal and extension allowlist protection.
- Mobile-first responsive gallery for OpenSCAD 3D renders (.png/.stl/.scad),
  KiCad PCB exports (.svg/.json/.kicad_pcb), and X11 video recordings (.mp4).
"""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
import html
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import mimetypes
from pathlib import Path
import shutil
import subprocess
from typing import Any
from urllib.parse import quote, unquote, urlparse

DEFAULT_ARTIFACT_DIR = Path("reports/sandbox-artifacts")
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


def render_gallery_html(root: Path, host: str, port: int, bind_source: str) -> str:
    """Renders a self-contained, mobile-first HTML gallery (zero external CDNs)."""
    items = list_artifacts(root)
    total_bytes = sum(i["size_bytes"] for i in items)
    cad_count = sum(1 for i in items if i["category"] == "cad")
    pcb_count = sum(1 for i in items if i["category"] == "pcb")
    vid_count = sum(1 for i in items if i["category"] == "video")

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

    return f"""<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>Omega 沙箱成品预览</title>
<style>
  :root {{
    --bg: #0b1020; --card: #141b33; --border: #253055;
    --text: #eef2ff; --muted: #9aa7cc; --accent: #5b8cff;
    --cad: #38bdf8; --pcb: #34d399; --video: #f472b6;
  }}
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    background: var(--bg); color: var(--text); padding: 14px 14px 40px;
  }}
  header {{
    max-width: 960px; margin: 0 auto 14px;
    background: var(--card); border: 1px solid var(--border);
    border-radius: 16px; padding: 16px;
  }}
  .top-row {{ display: flex; justify-content: space-between; align-items: center; gap: 10px; flex-wrap: wrap; }}
  h1 {{ margin: 0; font-size: 1.2rem; letter-spacing: 0.2px; }}
  .sub {{ color: var(--muted); font-size: 0.84rem; margin-top: 6px; word-break: break-all; }}
  .stats {{ display: flex; gap: 10px; flex-wrap: wrap; margin-top: 10px; font-size: 0.82rem; color: var(--muted); }}
  .stats span {{ background: #0f162b; border: 1px solid var(--border); padding: 4px 10px; border-radius: 999px; }}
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
    color: var(--text); background: #0f162b;
  }}
  .btn.primary {{ background: var(--accent); border-color: var(--accent); color: #fff; font-weight: 600; }}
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
    <h1>Omega 隔离沙箱成品预览</h1>
    <button class="refresh-btn" onclick="location.reload()">刷新成品</button>
  </div>
  <div class="sub">访问地址：{access_url}（{bind_label}） · 目录：{root_label}</div>
  <div class="stats">
    <span>共 {len(items)} 个成品</span>
    <span>总大小 {html.escape(format_bytes(total_bytes))}</span>
    <span>3D / 渲染 {cad_count}</span>
    <span>PCB / DRC {pcb_count}</span>
    <span>录像 {vid_count}</span>
  </div>
</header>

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


def make_handler(root: Path, host: str, port: int, bind_source: str) -> type[BaseHTTPRequestHandler]:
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

        def do_GET(self) -> None:  # noqa: N802
            parsed = urlparse(self.path)
            path = parsed.path

            if path in {"/", "/index.html"}:
                page = render_gallery_html(root, host, port, bind_source).encode("utf-8")
                self._send_bytes(page, "text/html; charset=utf-8")
                return

            if path == "/api/artifacts":
                payload = json.dumps(
                    {
                        "ok": True,
                        "artifact_dir": str(root),
                        "bind_host": host,
                        "bind_source": bind_source,
                        "count": len(list_artifacts(root)),
                        "artifacts": list_artifacts(root),
                    },
                    ensure_ascii=False,
                    indent=2,
                ).encode("utf-8")
                self._send_bytes(payload, "application/json; charset=utf-8")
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

    return PreviewHandler


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Lightweight Tailscale mobile web preview for Omega sandbox artifacts."
    )
    parser.add_argument(
        "--dir",
        default=str(DEFAULT_ARTIFACT_DIR),
        help="Artifact directory to serve (default: reports/sandbox-artifacts)",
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
        help="Print resolved bind address and artifact summary as JSON without starting server",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_arg_parser().parse_args(argv)
    root = Path(args.dir)
    root.mkdir(parents=True, exist_ok=True)
    host, bind_source = resolve_bind_host(args.bind)
    items = list_artifacts(root)
    info = {
        "ok": True,
        "url": f"http://{host}:{args.port}/",
        "bind_host": host,
        "bind_source": bind_source,
        "port": args.port,
        "artifact_dir": str(root.resolve()),
        "artifact_count": len(items),
        "public_exposure": host in {"0.0.0.0", "::"},
    }
    print(json.dumps(info, ensure_ascii=False, indent=2), flush=True)
    if args.dry_run:
        return 0
    server = ThreadingHTTPServer((host, args.port), make_handler(root, host, args.port, bind_source))
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
