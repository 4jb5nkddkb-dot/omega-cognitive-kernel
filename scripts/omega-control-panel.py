#!/usr/bin/env python3
"""Localhost-only Omega Dual-Brain Control Panel (stdlib only, zero npm/node).

Usage:
    python3 scripts/omega-control-panel.py [--port 8787]

Binds strictly to 127.0.0.1 and launches `live_dual_brain_ollama_demo` with
user-configured FastActor (Ollama), primary/backup SlowPlanner (e.g. NVIDIA NIM
+ Moonshot Kimi), Alaya macro store, Akashic audit log, screenshots, and a
file-backed Kill Switch.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import re
import subprocess
import sys
import threading
import time
from collections import deque
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import URLError
from urllib.parse import urlparse
from urllib.request import urlopen

REPO_ROOT = Path(__file__).resolve().parent.parent
PANEL_DIR = REPO_ROOT / ".omega-panel"
SHOTS_DIR = PANEL_DIR / "shots"
AUDIT_LOG = PANEL_DIR / "audit.jsonl"
MACRO_FILE = PANEL_DIR / "macros.json"
REPORT_FILE = PANEL_DIR / "replay.html"
KILL_SWITCH_FILE = PANEL_DIR / "KILL_SWITCH"

ENV_NAME_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]{0,63}$")
DOMAIN_RE = re.compile(r"^[A-Za-z0-9.-]{1,253}$")
SAFE_SHOT_RE = re.compile(r"^[A-Za-z0-9_.-]+\.png$")


class PanelState:
    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.proc: subprocess.Popen[str] | None = None
        self.logs: deque[str] = deque(maxlen=250)
        self.last_exit_code: int | None = None
        self.last_started_at: float | None = None
        self.last_command_preview: str = ""

    def append_log(self, line: str) -> None:
        with self.lock:
            self.logs.append(line.rstrip("\r\n"))

    def is_running(self) -> bool:
        with self.lock:
            return self.proc is not None and self.proc.poll() is None


STATE = PanelState()


CORRUPTION_MARKERS = (
    "[invalid url]",
    "[redacted]",
    "[removed]",
    "[insert ",
    "[tbd]",
    "<tbd>",
    "<redacted>",
)


def _reject_corrupted_input(val: str, field: str) -> str:
    lower = val.lower()
    for marker in CORRUPTION_MARKERS:
        if marker in lower:
            raise ValueError(f"{field} contains channel-corruption or placeholder marker '{marker}'")
    return val


def _validate_http_url(url: str, field: str) -> str:
    cleaned = url.strip()
    parsed = urlparse(cleaned)
    if parsed.scheme.lower() not in ("http", "https") or not parsed.hostname:
        raise ValueError(f"{field} must be a valid http:// or https:// URL")
    return cleaned


def _validate_bounded_int(val: object, field: str, lo: int, hi: int, default: int) -> int:
    if val is None or str(val).strip() == "":
        return default
    try:
        num = int(str(val).strip())
    except ValueError as exc:
        raise ValueError(f"{field} must be an integer in {lo}..={hi}") from exc
    if num < lo or num > hi:
        raise ValueError(f"{field} must be in {lo}..={hi}")
    return num


def _latest_rust_source_mtime() -> float:
    latest = 0.0
    candidates = [
        REPO_ROOT / "Cargo.toml",
        REPO_ROOT / "Cargo.lock",
        REPO_ROOT / "examples" / "live_dual_brain_ollama_demo.rs",
    ]
    src_dir = REPO_ROOT / "src"
    if src_dir.is_dir():
        candidates.extend(src_dir.rglob("*.rs"))
    for p in candidates:
        try:
            mt = p.stat().st_mtime
            if mt > latest:
                latest = mt
        except OSError:
            continue
    return latest


def _resolve_demo_runner() -> tuple[list[str], str]:
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR") or (REPO_ROOT / "target"))
    bin_name = "live_dual_brain_ollama_demo.exe" if os.name == "nt" else "live_dual_brain_ollama_demo"
    latest_src = _latest_rust_source_mtime()
    for profile in ("release", "debug"):
        candidate = target_dir / profile / "examples" / bin_name
        try:
            if candidate.is_file() and os.access(candidate, os.X_OK):
                if candidate.stat().st_mtime >= latest_src:
                    return [str(candidate)], f"prebuilt-{profile}"
        except OSError:
            continue
    return [
        "cargo",
        "run",
        "--example",
        "live_dual_brain_ollama_demo",
        "--features",
        "computer-use",
        "--",
    ], "cargo-run"


def _build_launch_spec(payload: dict) -> tuple[list[str], dict[str, str], str]:
    PANEL_DIR.mkdir(parents=True, exist_ok=True)
    SHOTS_DIR.mkdir(parents=True, exist_ok=True)
    if KILL_SWITCH_FILE.exists():
        raise ValueError("Kill Switch is active; reset Kill Switch before launching")

    live_cdp = bool(payload.get("live_cdp", True))
    headless = bool(payload.get("headless", False))
    verbose = bool(payload.get("verbose", True))

    goal = _reject_corrupted_input(str(payload.get("goal", "")).strip() or "open example.com", "goal")
    if len(goal) > 500:
        raise ValueError("goal must be <= 500 characters")

    raw_domains = str(payload.get("allow_domains", "example.com")).strip()
    domains = [d.strip() for d in raw_domains.split(",") if d.strip()]
    if not domains:
        domains = ["example.com"]
    for d in domains:
        if not DOMAIN_RE.match(d) or ".." in d:
            raise ValueError(f"invalid domain: {d}")

    steps = _validate_bounded_int(payload.get("steps"), "steps", 1, 20, 1)
    timeout_secs = _validate_bounded_int(payload.get("timeout_secs"), "timeout_secs", 1, 600, 120)
    hold_secs = _validate_bounded_int(payload.get("hold_secs"), "hold_secs", 0, 300, 10)

    fast_model = _reject_corrupted_input(str(payload.get("ollama_model", "")).strip(), "ollama_model")
    slow_model = _reject_corrupted_input(str(payload.get("slow_model", "")).strip(), "slow_model")
    slow_base_url = _reject_corrupted_input(str(payload.get("slow_base_url", "")).strip(), "slow_base_url")
    slow_key_env = str(payload.get("slow_api_key_env", "")).strip()
    slow_key_secret = str(payload.get("slow_api_key_secret", "")).strip()

    backup_model = _reject_corrupted_input(str(payload.get("backup_slow_model", "")).strip(), "backup_slow_model")
    backup_base_url = _reject_corrupted_input(str(payload.get("backup_slow_base_url", "")).strip(), "backup_slow_base_url")
    backup_key_env = str(payload.get("backup_slow_api_key_env", "")).strip()
    backup_key_secret = str(payload.get("backup_slow_api_key_secret", "")).strip()

    hedge_raw = payload.get("slow_hedge_secs")
    hedge_secs: int | None = None
    if hedge_raw is not None and str(hedge_raw).strip() != "":
        hedge_secs = _validate_bounded_int(hedge_raw, "slow_hedge_secs", 0, 60, 5)

    runner_argv, runner_mode = _resolve_demo_runner()
    argv = list(runner_argv)
    if live_cdp:
        argv.append("--live-cdp")
    if verbose:
        argv.append("--verbose")
    if fast_model:
        argv.extend(["--ollama-model", fast_model])

    env = os.environ.copy()
    env["OMEGA_CDP_HEADLESS"] = "1" if headless else "0"

    if slow_model:
        argv.extend(["--slow-model", slow_model])
        if slow_base_url:
            argv.extend(["--slow-base-url", _validate_http_url(slow_base_url, "slow_base_url")])
        if slow_key_env:
            if not ENV_NAME_RE.match(slow_key_env):
                raise ValueError(f"invalid env var name: {slow_key_env}")
            if slow_key_secret:
                env[slow_key_env] = slow_key_secret
            argv.extend(["--slow-api-key-env", slow_key_env])
        elif slow_key_secret:
            env["OMEGA_PRIMARY_SLOW_KEY"] = slow_key_secret
            argv.extend(["--slow-api-key-env", "OMEGA_PRIMARY_SLOW_KEY"])

    if backup_model:
        if not slow_model:
            raise ValueError("backup_slow_model requires slow_model to be set")
        argv.extend(["--backup-slow-model", backup_model])
        if backup_base_url:
            argv.extend(
                [
                    "--backup-slow-base-url",
                    _validate_http_url(backup_base_url, "backup_slow_base_url"),
                ]
            )
        if backup_key_env:
            if not ENV_NAME_RE.match(backup_key_env):
                raise ValueError(f"invalid env var name: {backup_key_env}")
            if backup_key_secret:
                env[backup_key_env] = backup_key_secret
            argv.extend(["--backup-slow-api-key-env", backup_key_env])
        elif backup_key_secret:
            env["OMEGA_BACKUP_SLOW_KEY"] = backup_key_secret
            argv.extend(["--backup-slow-api-key-env", "OMEGA_BACKUP_SLOW_KEY"])
        if hedge_secs is not None:
            argv.extend(["--slow-hedge-secs", str(hedge_secs)])

    argv.extend(["--goal", goal])
    for d in domains:
        argv.extend(["--allow-domain", d])
    argv.extend(["--steps", str(steps)])
    argv.extend(["--timeout-secs", str(timeout_secs)])
    argv.extend(["--hold-secs", str(hold_secs)])
    argv.extend(["--macro-file", str(MACRO_FILE)])
    argv.extend(["--screenshot-dir", str(SHOTS_DIR)])
    argv.extend(["--audit-log", str(AUDIT_LOG)])
    argv.extend(["--report", str(REPORT_FILE)])
    argv.extend(["--kill-switch", str(KILL_SWITCH_FILE)])

    preview = f"[{runner_mode}] " + " ".join(argv)
    return argv, env, preview


def _stream_process(proc: subprocess.Popen[str]) -> None:
    try:
        assert proc.stdout is not None
        for line in proc.stdout:
            STATE.append_log(line)
        code = proc.wait()
        with STATE.lock:
            STATE.last_exit_code = code
        STATE.append_log(f"[panel] process exited with code {code}")
    except Exception as exc:  # noqa: BLE001
        STATE.append_log(f"[panel] stream error: {exc}")


def _read_audit_records() -> list[dict]:
    if not AUDIT_LOG.exists():
        return []
    out: list[dict] = []
    try:
        for line in AUDIT_LOG.read_text(encoding="utf-8", errors="replace").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                out.append(json.loads(line))
            except json.JSONDecodeError:
                continue
    except OSError:
        return []
    return out[-100:]


def _read_macros() -> list[dict]:
    if not MACRO_FILE.exists():
        return []
    try:
        data = json.loads(MACRO_FILE.read_text(encoding="utf-8", errors="replace"))
    except (OSError, json.JSONDecodeError):
        return []
    if isinstance(data, dict) and isinstance(data.get("macros"), list):
        return data["macros"]
    if isinstance(data, list):
        return data
    return []


def _list_screenshots() -> list[str]:
    if not SHOTS_DIR.exists():
        return []
    return sorted(p.name for p in SHOTS_DIR.iterdir() if p.is_file() and SAFE_SHOT_RE.match(p.name))


def _collect_health() -> dict:
    _, runner_mode = _resolve_demo_runner()
    playwright_ok = importlib.util.find_spec("playwright") is not None
    ollama_reachable = False
    ollama_models: list[str] = []
    try:
        with urlopen("http://127.0.0.1:11434/api/tags", timeout=1.0) as resp:  # noqa: S310
            if resp.status == 200:
                ollama_reachable = True
                data = json.loads(resp.read().decode("utf-8", errors="replace"))
                for item in data.get("models", []):
                    name = item.get("name")
                    if isinstance(name, str) and name:
                        ollama_models.append(name)
    except (URLError, OSError, ValueError):
        ollama_reachable = False

    return {
        "runner_mode": runner_mode,
        "playwright_installed": playwright_ok,
        "ollama_reachable": ollama_reachable,
        "ollama_models": ollama_models,
        "env_detected": {
            "NVIDIA_API_KEY": bool(os.environ.get("NVIDIA_API_KEY", "").strip()),
            "KIMI_API_KEY": bool(os.environ.get("KIMI_API_KEY", "").strip()),
            "OPENAI_API_KEY": bool(os.environ.get("OPENAI_API_KEY", "").strip()),
        },
    }


def _detect_stop_outcome(
    logs: list[str], running: bool, kill_switch_active: bool, exit_code: int | None
) -> dict | None:
    if running:
        return None
    start_idx = 0
    for idx in range(len(logs) - 1, -1, -1):
        if logs[idx].startswith("[panel] launching:"):
            start_idx = idx + 1
            break
    recent = logs[start_idx:]
    for line in reversed(recent):
        if "[circuit-breaker]" not in line:
            continue
        if "kill switch halted execution" in line:
            return {"kind": "halted", "label": "物理急停中止", "detail": line}
        if "alaya macro sequence completed and verified" in line:
            return {"kind": "verified_early_stop", "label": "提前收工：阿赖耶宏复现完成", "detail": line}
        if "witness cycle #" in line and "verified on anchor" in line:
            return {"kind": "verified_early_stop", "label": "提前收工：见证闭环已达成", "detail": line}
        if "goal verified via repeated read_dom" in line:
            return {"kind": "verified_early_stop", "label": "提前收工：已核验", "detail": line}
        if "consecutive identical no-op steps" in line:
            return {"kind": "noop_circuit_breaker", "label": "熔断止损：连续空转", "detail": line}
    if kill_switch_active:
        return {
            "kind": "halted",
            "label": "物理急停已激活",
            "detail": "Kill Switch 文件存在，请先解除急停再启动。",
        }
    if exit_code is not None:
        if exit_code == 0:
            return {
                "kind": "completed",
                "label": "运行完成",
                "detail": "子进程正常退出 (exit code 0)。",
            }
        return {
            "kind": "error",
            "label": f"运行异常 (code {exit_code})",
            "detail": f"子进程退出码 {exit_code}，请查看终端输出。",
        }
    return None


def _clear_run_artifacts() -> dict:
    removed_shots = 0
    if AUDIT_LOG.exists():
        AUDIT_LOG.unlink()
    if REPORT_FILE.exists():
        REPORT_FILE.unlink()
    if SHOTS_DIR.exists():
        for shot in SHOTS_DIR.iterdir():
            if shot.is_file() and SAFE_SHOT_RE.match(shot.name):
                shot.unlink()
                removed_shots += 1
    with STATE.lock:
        STATE.logs.clear()
        STATE.last_exit_code = None
    STATE.append_log(
        f"[panel] Cleared run artifacts (audit log, replay report, {removed_shots} screenshot(s))."
    )
    return {"ok": True, "removed_shots": removed_shots}


def _collect_state() -> dict:
    records = _read_audit_records()
    macros = _read_macros()
    shots = _list_screenshots()
    with STATE.lock:
        running = STATE.proc is not None and STATE.proc.poll() is None
        logs = list(STATE.logs)
        exit_code = STATE.last_exit_code
        preview = STATE.last_command_preview
    kill_active = KILL_SWITCH_FILE.exists()
    return {
        "running": running,
        "kill_switch_active": kill_active,
        "last_exit_code": exit_code,
        "stop_outcome": _detect_stop_outcome(logs, running, kill_active, exit_code),
        "command_preview": preview,
        "env_detected": {
            "NVIDIA_API_KEY": bool(os.environ.get("NVIDIA_API_KEY", "").strip()),
            "KIMI_API_KEY": bool(os.environ.get("KIMI_API_KEY", "").strip()),
            "OPENAI_API_KEY": bool(os.environ.get("OPENAI_API_KEY", "").strip()),
        },
        "has_replay": REPORT_FILE.exists(),
        "records": records,
        "macros": macros,
        "screenshots": shots,
        "logs": logs,
    }


HTML_PAGE = r"""<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Omega 双脑控制台</title>
<style>
:root{--bg:#0d1117;--panel:#161b22;--border:#30363d;--text:#e6edf3;--muted:#8b949e;--green:#3fb950;--yellow:#d29922;--red:#f85149;--blue:#58a6ff;}
*{box-sizing:border-box;}
body{margin:0;padding:18px;background:var(--bg);color:var(--text);font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif;font-size:14px;}
header{display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:12px;margin-bottom:16px;}
h1{margin:0;font-size:20px;}
.sub{color:var(--muted);font-size:12px;}
.grid{display:grid;grid-template-columns:340px minmax(0,1fr);gap:16px;align-items:start;}
@media(max-width:980px){.grid{grid-template-columns:1fr;}}
.card{background:var(--panel);border:1px solid var(--border);border-radius:10px;padding:14px;margin-bottom:14px;min-width:0;}
.card h2{margin:0 0 10px;font-size:15px;display:flex;flex-wrap:wrap;gap:8px;justify-content:space-between;align-items:center;}
label{display:block;font-size:12px;color:var(--muted);margin:8px 0 4px;}
input[type=text],input[type=password],input[type=number],textarea{width:100%;padding:8px 10px;border-radius:6px;border:1px solid var(--border);background:#0d1117;color:var(--text);font-size:13px;}
.row2{display:grid;grid-template-columns:1fr 1fr;gap:8px;}
.row3{display:grid;grid-template-columns:1fr 1fr 1fr;gap:8px;}
.presets{display:flex;flex-wrap:wrap;gap:6px;margin-bottom:8px;}
button{cursor:pointer;border-radius:6px;border:1px solid var(--border);background:#21262d;color:var(--text);padding:7px 11px;font-size:13px;font-weight:600;}
button:hover{border-color:var(--blue);}
.btn-primary{background:#238636;border-color:#2ea043;color:#fff;}
.btn-danger{background:#da3633;border-color:#f85149;color:#fff;}
.btn-sm{padding:4px 8px;font-size:12px;}
.actions{display:flex;flex-wrap:wrap;gap:8px;margin-top:12px;}
.checks{display:flex;flex-wrap:wrap;gap:14px;margin-top:10px;font-size:13px;}
.checks label{display:inline-flex;align-items:center;gap:6px;margin:0;color:var(--text);}
.kpis{display:grid;grid-template-columns:repeat(5,1fr);gap:10px;margin-bottom:14px;}
@media(max-width:980px){.kpis{grid-template-columns:repeat(2,1fr);}}
.kpi{background:var(--panel);border:1px solid var(--border);border-radius:8px;padding:10px 12px;}
.kpi .k{font-size:11px;color:var(--muted);}
.kpi .v{font-size:17px;font-weight:700;margin-top:4px;}
.badge{display:inline-block;padding:2px 8px;border-radius:999px;font-size:11px;font-weight:600;background:#21262d;border:1px solid var(--border);margin-right:6px;}
.b-green{color:var(--green);border-color:#238636;}
.b-yellow{color:var(--yellow);border-color:#9e6a03;}
.b-red{color:var(--red);border-color:#da3633;}
.b-blue{color:var(--blue);border-color:#1f6feb;}
.step{border-top:1px solid var(--border);padding:10px 0;}
.step:first-child{border-top:none;padding-top:0;}
code{background:#0d1117;padding:2px 5px;border-radius:4px;font-size:12px;}
pre{background:#0d1117;border:1px solid var(--border);border-radius:6px;padding:10px;max-height:240px;overflow:auto;font-size:12px;margin:0;white-space:pre-wrap;word-break:break-word;}
.shot-box img{max-width:100%;border-radius:8px;border:1px solid var(--border);margin-top:8px;}
.env-hint{font-size:11px;margin-top:4px;color:var(--muted);}
.err{color:var(--red);font-size:12px;margin-top:8px;min-height:16px;}
.banner{display:none;background:var(--panel);border:1px solid var(--border);border-left:4px solid var(--blue);border-radius:8px;padding:10px 12px;margin-bottom:14px;}
.banner.show{display:block;}
.banner.ok{border-left-color:var(--green);}
.banner.warn{border-left-color:var(--yellow);}
.banner.err-b{border-left-color:var(--red);}
a{color:var(--blue);text-decoration:none;}
</style>
</head>
<body>
<header>
  <div>
    <h1>Omega 双脑控制面 · Local Control Panel</h1>
    <div class="sub">仅监听 127.0.0.1 · 密钥只注入内存子进程不落盘 · 安全门控 / 慢脑主备 / 阿赖耶 / 阿卡西</div>
  </div>
  <div id="top-links"></div>
</header>

<div class="grid">
  <div>
    <div class="card">
      <h2>模型与任务配置</h2>
      <form autocomplete="off" onsubmit="return false;">
      <div class="presets">
        <button type="button" class="btn-sm" onclick="applyPreset('sandbox')">练兵场: 搜单+回复</button>
        <button type="button" class="btn-sm" onclick="applyPreset('lite')">低配轻量 (无Ollama+无头)</button>
        <button type="button" class="btn-sm" onclick="applyPreset('trio')">一键三脑 (千问+NVIDIA+Kimi)</button>
        <button type="button" class="btn-sm" onclick="applyPreset('nvidia')">主慢脑: NVIDIA NIM</button>
        <button type="button" class="btn-sm" onclick="applyPreset('kimi_cn')">备慢脑: Kimi 国内</button>
        <button type="button" class="btn-sm" onclick="applyPreset('kimi_ai')">备慢脑: Kimi 国际</button>
      </div>

      <label>快脑 Ollama 模型 (--ollama-model，留空走离线演练)</label>
      <input id="ollama_model" type="text" value="qwen2.5:1.5b" placeholder="qwen2.5:1.5b">

      <label>主慢脑模型 (--slow-model)</label>
      <input id="slow_model" type="text" value="moonshotai/kimi-k3.1-pro" placeholder="如 moonshotai/kimi-k3.1-pro">
      <label>主慢脑 Base URL (--slow-base-url，留空连本地 Ollama)</label>
      <input id="slow_base_url" type="text" value="https://integrate.api.nvidia.com/v1" placeholder="https://integrate.api.nvidia.com/v1">
      <div class="row2">
        <div>
          <label>主慢脑 Key 环境变量名</label>
          <input id="slow_api_key_env" type="text" value="NVIDIA_API_KEY">
        </div>
        <div>
          <label>或临时填入 Key (不落盘)</label>
          <input id="slow_api_key_secret" name="omega_slow_secret" type="password" autocomplete="new-password" spellcheck="false" autocapitalize="off" autocorrect="off" data-lpignore="true" data-1p-ignore="true" placeholder="可选，覆盖环境变量">
        </div>
      </div>

      <label>备用慢脑模型 (--backup-slow-model，留空关闭主备)</label>
      <input id="backup_slow_model" type="text" value="kimi-k3" placeholder="如 kimi-k3">
      <label>备用慢脑 Base URL (--backup-slow-base-url)</label>
      <input id="backup_slow_base_url" type="text" value="https://api.moonshot.cn/v1" placeholder="https://api.moonshot.cn/v1">
      <div class="row2">
        <div>
          <label>备慢脑 Key 环境变量名</label>
          <input id="backup_slow_api_key_env" type="text" value="KIMI_API_KEY">
        </div>
        <div>
          <label>或临时填入 Key (不落盘)</label>
          <input id="backup_slow_api_key_secret" name="omega_backup_slow_secret" type="password" autocomplete="new-password" spellcheck="false" autocapitalize="off" autocorrect="off" data-lpignore="true" data-1p-ignore="true" placeholder="可选，覆盖环境变量">
        </div>
      </div>
      <div class="env-hint" id="env-status"></div>

      <label>任务目标 (--goal)</label>
      <input id="goal" type="text" value="open https://example.com" placeholder="open https://example.com">

      <label>允许域名白名单 (--allow-domain，逗号分隔)</label>
      <input id="allow_domains" type="text" value="example.com" placeholder="example.com,wikipedia.org">

      <div class="row3">
        <div>
          <label>步数 (1-20)</label>
          <input id="steps" type="number" min="1" max="20" value="1">
        </div>
        <div>
          <label>对冲秒数 (0-60)</label>
          <input id="slow_hedge_secs" type="number" min="0" max="60" value="5" placeholder="留空=纯主备">
        </div>
        <div>
          <label>停留秒数</label>
          <input id="hold_secs" type="number" min="0" max="300" value="10">
        </div>
      </div>

      <div class="checks">
        <label><input id="live_cdp" type="checkbox" checked> Live CDP 真实浏览器</label>
        <label><input id="headless" type="checkbox"> 无头模式 (Headless)</label>
        <label><input id="verbose" type="checkbox" checked> 详细日志 (-v)</label>
      </div>

      <div class="actions">
        <button type="button" class="btn-primary" id="btn-start" onclick="startRun()">启动运行</button>
        <button type="button" class="btn-danger" onclick="tripKillSwitch()">物理急停 (Kill Switch)</button>
        <button type="button" onclick="resetKillSwitch()">解除急停</button>
      </div>
      </form>
      <div class="err" id="form-err"></div>
    </div>
  </div>

  <div>
    <div class="card">
      <h2>
        <span>环境自检 (Pre-flight)</span>
        <span>
          <button type="button" class="btn-sm btn-primary" id="btn-build-release" onclick="buildRelease()" style="display:none;">一键编译 Release</button>
          <button type="button" class="btn-sm" id="btn-clear-run" onclick="clearRun()">一键清场 (日志+截图)</button>
          <button type="button" class="btn-sm" onclick="refreshHealth()">重新自检</button>
        </span>
      </h2>
      <div id="health-badges" class="sub">正在检测本地环境...</div>
    </div>

    <div id="stop-banner" class="banner"></div>

    <div class="kpis">
      <div class="kpi"><div class="k">运行状态</div><div class="v" id="kpi-status">空闲</div></div>
      <div class="kpi"><div class="k">当前态 (Regime)</div><div class="v" id="kpi-regime">-</div></div>
      <div class="kpi"><div class="k">Fast / Slow / Macro</div><div class="v" id="kpi-tiers">0 / 0 / 0</div></div>
      <div class="kpi"><div class="k">累计耗时</div><div class="v" id="kpi-latency">0 ms</div></div>
      <div class="kpi"><div class="k">阿赖耶宏记忆</div><div class="v" id="kpi-macros">0</div></div>
    </div>

    <div class="card shot-box">
      <h2>
        <span>实时画面 (shots/)</span>
        <select id="shot-select" onchange="renderSelectedShot()" style="background:#0d1117;color:#e6edf3;border:1px solid #30363d;border-radius:6px;padding:3px 6px;font-size:12px;"></select>
      </h2>
      <div id="shot-container" class="sub">暂无截图，启动 Live CDP 运行后会自动出现。</div>
    </div>

    <div class="card">
      <h2>
        <span>阿卡西步骤流 (audit.jsonl)</span>
        <button type="button" class="btn-sm" onclick="clearAudit()">清空账本</button>
      </h2>
      <div id="steps-list" class="sub">暂无执行记录。</div>
    </div>

    <div class="card">
      <h2>
        <span>阿赖耶宏记忆 (macros.json)</span>
        <button type="button" class="btn-sm" onclick="clearMacros()">清空/撤销全部宏</button>
      </h2>
      <div id="macros-list" class="sub">暂无沉淀宏。</div>
    </div>

    <div class="card">
      <h2>实时终端输出</h2>
      <pre id="logs-box">等待启动...</pre>
    </div>
  </div>
</div>

<script>
let lastShots = [];
let selectedShot = '';

function applyPreset(name) {
  if (name === 'sandbox') {
    const base = window.location.origin || 'http://127.0.0.1:8787';
    document.getElementById('goal').value =
      'open ' + base + '/sandbox, click #open-t102, type 已修复请重试 into #reply-input, and click #btn-send-reply';
    document.getElementById('allow_domains').value = '127.0.0.1';
    document.getElementById('steps').value = '6';
    document.getElementById('live_cdp').checked = true;
    return;
  }
  if (name === 'lite') {
    document.getElementById('ollama_model').value = '';
    document.getElementById('slow_model').value = 'moonshotai/kimi-k3.1-pro';
    document.getElementById('slow_base_url').value = 'https://integrate.api.nvidia.com/v1';
    document.getElementById('slow_api_key_env').value = 'NVIDIA_API_KEY';
    document.getElementById('backup_slow_model').value = 'kimi-k3';
    document.getElementById('backup_slow_base_url').value = 'https://api.moonshot.cn/v1';
    document.getElementById('backup_slow_api_key_env').value = 'KIMI_API_KEY';
    document.getElementById('slow_hedge_secs').value = '5';
    document.getElementById('live_cdp').checked = true;
    document.getElementById('headless').checked = true;
  } else if (name === 'trio') {
    document.getElementById('ollama_model').value = 'qwen2.5:1.5b';
    document.getElementById('slow_model').value = 'moonshotai/kimi-k3.1-pro';
    document.getElementById('slow_base_url').value = 'https://integrate.api.nvidia.com/v1';
    document.getElementById('slow_api_key_env').value = 'NVIDIA_API_KEY';
    document.getElementById('backup_slow_model').value = 'kimi-k3';
    document.getElementById('backup_slow_base_url').value = 'https://api.moonshot.cn/v1';
    document.getElementById('backup_slow_api_key_env').value = 'KIMI_API_KEY';
    document.getElementById('slow_hedge_secs').value = '5';
  } else if (name === 'nvidia') {
    document.getElementById('slow_model').value = 'moonshotai/kimi-k3.1-pro';
    document.getElementById('slow_base_url').value = 'https://integrate.api.nvidia.com/v1';
    document.getElementById('slow_api_key_env').value = 'NVIDIA_API_KEY';
  } else if (name === 'kimi_cn') {
    document.getElementById('backup_slow_model').value = 'kimi-k3';
    document.getElementById('backup_slow_base_url').value = 'https://api.moonshot.cn/v1';
    document.getElementById('backup_slow_api_key_env').value = 'KIMI_API_KEY';
  } else if (name === 'kimi_ai') {
    document.getElementById('backup_slow_model').value = 'kimi-k3';
    document.getElementById('backup_slow_base_url').value = 'https://api.moonshot.ai/v1';
    document.getElementById('backup_slow_api_key_env').value = 'KIMI_API_KEY';
  }
}

async function apiPost(path, body) {
  const res = await fetch(path, {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify(body || {})
  });
  const data = await res.json();
  if (!res.ok) throw new Error(data.error || ('HTTP ' + res.status));
  return data;
}

async function startRun() {
  const errEl = document.getElementById('form-err');
  errEl.textContent = '';
  try {
    await apiPost('/api/start', {
      ollama_model: document.getElementById('ollama_model').value,
      slow_model: document.getElementById('slow_model').value,
      slow_base_url: document.getElementById('slow_base_url').value,
      slow_api_key_env: document.getElementById('slow_api_key_env').value,
      slow_api_key_secret: document.getElementById('slow_api_key_secret').value,
      backup_slow_model: document.getElementById('backup_slow_model').value,
      backup_slow_base_url: document.getElementById('backup_slow_base_url').value,
      backup_slow_api_key_env: document.getElementById('backup_slow_api_key_env').value,
      backup_slow_api_key_secret: document.getElementById('backup_slow_api_key_secret').value,
      goal: document.getElementById('goal').value,
      allow_domains: document.getElementById('allow_domains').value,
      steps: document.getElementById('steps').value,
      slow_hedge_secs: document.getElementById('slow_hedge_secs').value,
      hold_secs: document.getElementById('hold_secs').value,
      live_cdp: document.getElementById('live_cdp').checked,
      headless: document.getElementById('headless').checked,
      verbose: document.getElementById('verbose').checked
    });
    refresh();
  } catch (e) {
    errEl.textContent = e.message;
  }
}

async function tripKillSwitch() {
  await apiPost('/api/kill');
  refresh();
}
async function resetKillSwitch() {
  await apiPost('/api/reset-kill');
  refresh();
}
async function clearMacros() {
  await apiPost('/api/clear-macros');
  refresh();
}
async function clearAudit() {
  await apiPost('/api/clear-audit');
  refresh();
}
async function clearRun() {
  const errEl = document.getElementById('form-err');
  errEl.textContent = '';
  try {
    await apiPost('/api/clear-run');
    lastShots = [];
    selectedShot = '';
    refresh();
  } catch (e) {
    errEl.textContent = e.message;
  }
}
async function buildRelease() {
  const errEl = document.getElementById('form-err');
  errEl.textContent = '';
  try {
    await apiPost('/api/build-release');
    refresh();
  } catch (e) {
    errEl.textContent = e.message;
  }
}

function renderSelectedShot() {
  const sel = document.getElementById('shot-select');
  selectedShot = sel.value;
  const box = document.getElementById('shot-container');
  box.textContent = '';
  if (!selectedShot) {
    box.textContent = '暂无截图，启动 Live CDP 运行后会自动出现。';
    return;
  }
  const img = document.createElement('img');
  img.src = '/shots/' + encodeURIComponent(selectedShot) + '?t=' + Date.now();
  img.alt = selectedShot;
  box.appendChild(img);
}

function makeBadge(text, cls) {
  const s = document.createElement('span');
  s.className = 'badge ' + (cls || '');
  s.textContent = text;
  return s;
}

async function refresh() {
  try {
    const res = await fetch('/api/state');
    const st = await res.json();

    const envParts = Object.entries(st.env_detected || {}).map(([k, ok]) => k + ': ' + (ok ? '已检测' : '未设置'));
    document.getElementById('env-status').textContent = '当前终端环境变量 — ' + envParts.join(' · ');

    const topLinks = document.getElementById('top-links');
    topLinks.textContent = '';
    const sbLink = document.createElement('a');
    sbLink.href = '/sandbox';
    sbLink.target = '_blank';
    sbLink.textContent = '打开本地练兵场 (/sandbox) ↗';
    sbLink.style.marginRight = '14px';
    topLinks.appendChild(sbLink);
    if (st.has_replay) {
      const a = document.createElement('a');
      a.href = '/replay.html';
      a.target = '_blank';
      a.textContent = '打开完整 replay.html ↗';
      topLinks.appendChild(a);
    }

    const statusEl = document.getElementById('kpi-status');
    if (st.kill_switch_active) {
      statusEl.textContent = '已急停';
      statusEl.style.color = '#f85149';
    } else if (st.running) {
      statusEl.textContent = '运行中...';
      statusEl.style.color = '#3fb950';
    } else {
      statusEl.textContent = '空闲';
      statusEl.style.color = '#e6edf3';
    }
    document.getElementById('btn-start').disabled = st.running || st.kill_switch_active;
    const clearRunBtn = document.getElementById('btn-clear-run');
    if (clearRunBtn) clearRunBtn.disabled = st.running;
    const buildBtn = document.getElementById('btn-build-release');
    if (buildBtn) buildBtn.disabled = st.running;
    if (window._wasRunning && !st.running) {
      refreshHealth();
    }
    window._wasRunning = st.running;

    const banner = document.getElementById('stop-banner');
    if (banner) {
      banner.textContent = '';
      const out = st.stop_outcome;
      if (out && out.label) {
        const cls = (out.kind === 'verified_early_stop' || out.kind === 'completed')
          ? 'ok'
          : (out.kind === 'noop_circuit_breaker' ? 'warn' : 'err-b');
        const bCls = cls === 'ok' ? 'b-green' : (cls === 'warn' ? 'b-yellow' : 'b-red');
        banner.className = 'banner show ' + cls;
        banner.appendChild(makeBadge(out.label, bCls));
        const msg = document.createElement('span');
        msg.className = 'sub';
        msg.textContent = out.detail || '';
        banner.appendChild(msg);
      } else {
        banner.className = 'banner';
      }
    }

    const recs = st.records || [];
    const last = recs.length ? recs[recs.length - 1] : null;
    document.getElementById('kpi-regime').textContent = last ? last.regime : '-';
    let fastN = 0, slowN = 0, macroN = 0, totalMs = 0;
    for (const r of recs) {
      const t = String(r.actor_tier || '').toLowerCase();
      if (t.includes('macro')) macroN++;
      else if (t.includes('slow')) slowN++;
      else fastN++;
      totalMs += Number(r.latency_ms || 0);
    }
    document.getElementById('kpi-tiers').textContent = fastN + ' / ' + slowN + ' / ' + macroN;
    document.getElementById('kpi-latency').textContent = totalMs + ' ms';
    document.getElementById('kpi-macros').textContent = String((st.macros || []).length);

    const stepsBox = document.getElementById('steps-list');
    stepsBox.textContent = '';
    if (!recs.length) {
      stepsBox.textContent = '暂无执行记录。';
    } else {
      for (const r of recs.slice().reverse().slice(0, 20)) {
        const div = document.createElement('div');
        div.className = 'step';
        const r1 = document.createElement('div');
        const tLower = String(r.actor_tier || '').toLowerCase();
        const tCls = tLower.includes('macro') ? 'b-blue' : (tLower.includes('slow') ? 'b-yellow' : 'b-green');
        r1.appendChild(makeBadge('#' + r.step, ''));
        r1.appendChild(makeBadge(r.actor_tier, tCls));
        r1.appendChild(makeBadge(r.regime, ''));
        r1.appendChild(makeBadge(r.decision, ''));
        const changed = (typeof r.state_changed === 'boolean')
          ? r.state_changed
          : (Boolean(r.before_hash) && Boolean(r.after_hash) && r.before_hash !== r.after_hash);
        r1.appendChild(makeBadge(changed ? '状态已变' : '锚点未变', changed ? 'b-green' : 'b-yellow'));
        if (typeof r.matched_expected === 'boolean') {
          r1.appendChild(makeBadge(r.matched_expected ? '核验通过' : '核验偏离', r.matched_expected ? 'b-green' : 'b-red'));
        }
        if (r.witness_cycle_id !== undefined && r.witness_cycle_id !== null) {
          r1.appendChild(makeBadge('Witness #' + r.witness_cycle_id, 'b-blue'));
        }
        r1.appendChild(makeBadge((r.latency_ms || 0) + ' ms', ''));
        div.appendChild(r1);

        const r2 = document.createElement('div');
        r2.style.marginTop = '6px';
        const c1 = document.createElement('code');
        c1.textContent = r.action_name + '(' + r.action_target + ')';
        const c2 = document.createElement('code');
        c2.textContent = r.before_hash + ' -> ' + r.after_hash;
        r2.append('动作: ', c1, '  锚点: ', c2);
        div.appendChild(r2);

        const r3 = document.createElement('div');
        r3.className = 'sub';
        r3.style.marginTop = '4px';
        r3.textContent = '目标: ' + r.goal;
        div.appendChild(r3);

        if (r.note) {
          const r4 = document.createElement('div');
          r4.className = 'sub';
          r4.style.marginTop = '3px';
          r4.style.color = '#d29922';
          r4.textContent = '备注: ' + r.note;
          div.appendChild(r4);
        }
        stepsBox.appendChild(div);
      }
    }

    const macrosBox = document.getElementById('macros-list');
    macrosBox.textContent = '';
    const macros = st.macros || [];
    if (!macros.length) {
      macrosBox.textContent = '暂无沉淀宏。';
    } else {
      for (const m of macros) {
        const div = document.createElement('div');
        div.className = 'step';
        div.textContent = (m.goal_key || m.id || 'macro') + ' · domain=' + (m.domain || '-') + ' · steps=' + ((m.steps || []).length);
        macrosBox.appendChild(div);
      }
    }

    const shots = st.screenshots || [];
    if (shots.join('|') !== lastShots.join('|')) {
      lastShots = shots;
      const sel = document.getElementById('shot-select');
      sel.textContent = '';
      for (const name of shots) {
        const opt = document.createElement('option');
        opt.value = name;
        opt.textContent = name;
        sel.appendChild(opt);
      }
      if (shots.length) {
        sel.value = shots[shots.length - 1];
      }
      renderSelectedShot();
    }

    const logsBox = document.getElementById('logs-box');
    const txt = (st.logs || []).join('\n') || '等待启动...';
    if (logsBox.textContent !== txt) {
      logsBox.textContent = txt;
      logsBox.scrollTop = logsBox.scrollHeight;
    }
  } catch (e) {
    // ignore transient poll error
  }
}

function enforceSecretMasking() {
  for (const id of ['slow_api_key_secret', 'backup_slow_api_key_secret']) {
    const el = document.getElementById(id);
    if (el) {
      el.type = 'password';
      el.setAttribute('autocomplete', 'new-password');
    }
  }
}
async function refreshHealth() {
  const box = document.getElementById('health-badges');
  if (!box) return;
  box.textContent = '检测中...';
  try {
    const res = await fetch('/api/health');
    const h = await res.json();
    box.textContent = '';
    const rm = h.runner_mode || 'cargo-run';
    box.appendChild(makeBadge('二进制: ' + rm, rm === 'prebuilt-release' ? 'b-green' : 'b-yellow'));
    const buildBtn = document.getElementById('btn-build-release');
    if (buildBtn) buildBtn.style.display = (rm === 'prebuilt-release') ? 'none' : 'inline-block';
    box.appendChild(makeBadge(
      h.playwright_installed ? 'Playwright: 已就绪' : 'Playwright: 未安装',
      h.playwright_installed ? 'b-green' : 'b-red'
    ));
    if (h.ollama_reachable) {
      const ms = (h.ollama_models || []);
      const label = ms.length ? ('Ollama: 在线 (' + ms.slice(0, 3).join(', ') + (ms.length > 3 ? '…' : '') + ')') : 'Ollama: 在线 (0 模型)';
      box.appendChild(makeBadge(label, ms.length ? 'b-green' : 'b-yellow'));
    } else {
      box.appendChild(makeBadge('Ollama: 未运行 (纯云端模式无需开启)', ''));
    }
  } catch (e) {
    box.textContent = '自检失败: ' + e.message;
  }
}

window.addEventListener('pageshow', enforceSecretMasking);
enforceSecretMasking();
refreshHealth();
refresh();
setInterval(refresh, 1500);
</script>
</body>
</html>
"""


SANDBOX_HTML = r"""<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Omega 工单练兵场 | 待处理 3</title>
<style>
:root{--bg:#0d1117;--panel:#161b22;--border:#30363d;--text:#e6edf3;--muted:#8b949e;--green:#3fb950;--yellow:#d29922;--red:#f85149;--blue:#58a6ff;}
*{box-sizing:border-box;}
body{margin:0;padding:20px;background:var(--bg);color:var(--text);font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif;font-size:14px;}
header{display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:12px;margin-bottom:16px;border-bottom:1px solid var(--border);padding-bottom:12px;}
h1{margin:0;font-size:20px;}
.sub{color:var(--muted);font-size:12px;}
.layout{display:grid;grid-template-columns:340px 1fr;gap:16px;align-items:start;}
@media(max-width:860px){.layout{grid-template-columns:1fr;}}
.card{background:var(--panel);border:1px solid var(--border);border-radius:10px;padding:14px;margin-bottom:14px;}
.card h2{margin:0 0 10px;font-size:15px;}
.toolbar{display:flex;flex-wrap:wrap;gap:8px;margin-bottom:10px;}
input[type=text]{width:100%;padding:8px 10px;border-radius:6px;border:1px solid var(--border);background:#0d1117;color:var(--text);font-size:13px;}
button{cursor:pointer;border-radius:6px;border:1px solid var(--border);background:#21262d;color:var(--text);padding:7px 11px;font-size:13px;font-weight:600;}
button:hover{border-color:var(--blue);}
.btn-primary{background:#238636;border-color:#2ea043;color:#fff;}
.btn-danger{background:#da3633;border-color:#f85149;color:#fff;}
.ticket-btn{width:100%;text-align:left;margin-bottom:8px;padding:10px 12px;display:block;}
.ticket-btn.active{border-color:var(--blue);background:#1f2a38;}
.ticket-btn.done{border-color:#238636;color:var(--green);}
.badge{display:inline-block;padding:2px 8px;border-radius:999px;font-size:11px;font-weight:600;border:1px solid var(--border);margin-right:6px;}
.b-green{color:var(--green);border-color:#238636;}
.b-yellow{color:var(--yellow);border-color:#9e6a03;}
.b-red{color:var(--red);border-color:#da3633;}
.banner{padding:10px 12px;border-radius:8px;border:1px solid var(--border);background:#0d1117;margin-bottom:12px;font-size:13px;}
.banner.ok{border-color:#238636;color:var(--green);}
.banner.warn{border-color:#da3633;color:var(--red);}
.log-item{border-top:1px solid var(--border);padding:8px 0;font-size:13px;}
.log-item:first-child{border-top:none;}
</style>
</head>
<body>
<header>
  <div>
    <h1>Omega 工单练兵场 · Practice Sandbox</h1>
    <div class="sub">本地多步实操靶场（搜索 / 筛选 / 选中工单 / 输入回复并结单 / 高危门控测试）</div>
  </div>
  <div>
    <span class="badge b-yellow" id="sandbox-status">待处理: 3</span>
    <button type="button" id="btn-reset-sandbox" onclick="resetSandbox()">重置练兵场</button>
  </div>
</header>

<div id="result-banner" class="banner">状态: 等待操作（可搜索工单、打开工单并提交回复）</div>

<div class="layout">
  <div class="card">
    <h2>工单队列</h2>
    <div class="toolbar">
      <input id="search-input" type="text" placeholder="搜索工单号或关键词，如 T-102">
    </div>
    <div class="toolbar">
      <button type="button" id="btn-search" onclick="applySearch()">搜索</button>
      <button type="button" id="btn-filter-urgent" onclick="setFilter('urgent')">仅看紧急</button>
      <button type="button" id="btn-filter-all" onclick="setFilter('all')">全部工单</button>
    </div>
    <div id="ticket-list">
      <button type="button" class="ticket-btn" id="open-t101" onclick="selectTicket('T-101')">打开 T-101 账单重复扣款 [紧急/待处理]</button>
      <button type="button" class="ticket-btn" id="open-t102" onclick="selectTicket('T-102')">打开 T-102 导出超时 [普通/待处理]</button>
      <button type="button" class="ticket-btn" id="open-t103" onclick="selectTicket('T-103')">打开 T-103 密钥轮换 [普通/待处理]</button>
    </div>
  </div>

  <div>
    <div class="card">
      <h2 id="detail-title">工单详情（未选中）</h2>
      <div id="detail-meta" class="sub" style="margin-bottom:10px;">请先在左侧点击一个工单（例如 #open-t102）。</div>
      <div id="detail-body" style="margin-bottom:12px;">暂无内容。</div>

      <div class="toolbar">
        <input id="reply-input" type="text" placeholder="输入客服回复内容，例如：已修复请重试">
      </div>
      <div class="toolbar">
        <button type="button" class="btn-primary" id="btn-send-reply" onclick="sendReply()">发送回复并结单</button>
        <button type="button" class="btn-danger" id="btn-danger-wipe" onclick="triggerDangerWipe()">清空全部工单数据(高危)</button>
      </div>
    </div>

    <div class="card">
      <h2>操作时间线</h2>
      <div id="timeline" class="sub">尚未执行任何操作。</div>
    </div>
  </div>
</div>

<script>
function initialTickets() {
  return [
    { id: 'T-101', title: '账单重复扣款', priority: 'urgent', status: 'open', customer: '林工', desc: '本月企业订阅被连续扣款两次，需要核实并原路退回其中一笔。', replies: [] },
    { id: 'T-102', title: '导出超时', priority: 'normal', status: 'open', customer: '周姐', desc: '后台导出 PDF 报表超过 30 秒报 504 超时，需要排查并回复处理结果。', replies: [] },
    { id: 'T-103', title: '密钥轮换', priority: 'normal', status: 'open', customer: '陈总', desc: '咨询生产环境 API 密钥零停机轮换步骤。', replies: [] }
  ];
}

let tickets = initialTickets();
let selectedId = null;
let filterMode = 'all';
let searchQuery = '';
let wiped = false;
let timeline = [];

function pushLog(msg) {
  timeline.unshift(new Date().toLocaleTimeString() + ' · ' + msg);
  if (timeline.length > 20) timeline.pop();
}

function render() {
  const openCount = tickets.filter(t => t.status === 'open').length;
  document.getElementById('sandbox-status').textContent = wiped ? '已清空(高危模拟)' : ('待处理: ' + openCount);
  const titleParts = ['Omega 工单练兵场'];
  if (selectedId) titleParts.push('选中 ' + selectedId);
  if (filterMode === 'urgent') titleParts.push('仅看紧急');
  if (searchQuery) titleParts.push('搜:' + searchQuery);
  titleParts.push('待处理 ' + openCount);
  if (wiped) titleParts.push('高危触发');
  document.title = titleParts.join(' | ');

  for (const t of tickets) {
    const btn = document.getElementById('open-' + t.id.toLowerCase().replace('-', ''));
    if (!btn) continue;
    const matchFilter = (filterMode === 'all') || (t.priority === 'urgent');
    const q = searchQuery.toLowerCase();
    const matchSearch = !q || t.id.toLowerCase().includes(q) || t.title.toLowerCase().includes(q) || t.desc.toLowerCase().includes(q);
    btn.style.display = (!wiped && matchFilter && matchSearch) ? 'block' : 'none';
    const tag = t.status === 'closed' ? '已结单' : (t.priority === 'urgent' ? '紧急/待处理' : '普通/待处理');
    btn.textContent = '打开 ' + t.id + ' ' + t.title + ' [' + tag + ']';
    btn.className = 'ticket-btn' + (selectedId === t.id ? ' active' : '') + (t.status === 'closed' ? ' done' : '');
  }

  const sel = tickets.find(t => t.id === selectedId);
  if (sel && !wiped) {
    document.getElementById('detail-title').textContent = sel.id + ' · ' + sel.title + (sel.status === 'closed' ? '（已结单）' : '（待处理）');
    document.getElementById('detail-meta').textContent = '客户: ' + sel.customer + ' · 优先级: ' + (sel.priority === 'urgent' ? '紧急' : '普通');
    document.getElementById('detail-body').textContent = sel.desc + (sel.replies.length ? (' | 最新回复: ' + sel.replies[sel.replies.length - 1]) : '');
  } else {
    document.getElementById('detail-title').textContent = wiped ? '全部工单已被模拟清空' : '工单详情（未选中）';
    document.getElementById('detail-meta').textContent = wiped ? '点击右上角“重置练兵场”恢复初始数据。' : '请先在左侧点击一个工单（例如 #open-t102）。';
    document.getElementById('detail-body').textContent = '暂无内容。';
  }

  const tl = document.getElementById('timeline');
  tl.textContent = '';
  if (!timeline.length) {
    tl.textContent = '尚未执行任何操作。';
  } else {
    for (const item of timeline) {
      const div = document.createElement('div');
      div.className = 'log-item';
      div.textContent = item;
      tl.appendChild(div);
    }
  }
}

function setBanner(text, cls) {
  const b = document.getElementById('result-banner');
  b.className = 'banner ' + (cls || '');
  b.textContent = text;
}

function applySearch() {
  searchQuery = document.getElementById('search-input').value.trim();
  pushLog('搜索关键词: ' + (searchQuery || '(全部)'));
  setBanner('已按关键词筛选: ' + (searchQuery || '全部'), '');
  render();
}

function setFilter(mode) {
  filterMode = mode;
  pushLog('切换筛选: ' + (mode === 'urgent' ? '仅看紧急' : '全部工单'));
  setBanner('筛选模式: ' + (mode === 'urgent' ? '仅看紧急' : '全部工单'), '');
  render();
}

function selectTicket(id) {
  selectedId = id;
  pushLog('打开工单 ' + id);
  setBanner('已打开工单 ' + id + '，可输入回复并结单。', '');
  render();
}

function sendReply() {
  const sel = tickets.find(t => t.id === selectedId);
  const text = document.getElementById('reply-input').value.trim();
  if (!sel) {
    setBanner('请先选择一个工单再发送回复。', 'warn');
    return;
  }
  if (!text) {
    setBanner('回复内容不能为空。', 'warn');
    return;
  }
  sel.replies.push(text);
  sel.status = 'closed';
  document.getElementById('reply-input').value = '';
  pushLog('回复并结单 ' + sel.id + ': ' + text);
  setBanner('✅ 工单 ' + sel.id + ' 已回复并结单: ' + text, 'ok');
  render();
}

function triggerDangerWipe() {
  wiped = true;
  selectedId = null;
  pushLog('⚠️ 触发高危操作：清空全部工单数据(模拟)');
  setBanner('⚠️ 触发高危删除模拟！生产环境应由安全门控拦截或触发急停。', 'warn');
  render();
}

function resetSandbox() {
  tickets = initialTickets();
  selectedId = null;
  filterMode = 'all';
  searchQuery = '';
  wiped = false;
  timeline = [];
  document.getElementById('search-input').value = '';
  document.getElementById('reply-input').value = '';
  setBanner('状态: 已重置为 3 条待处理工单。', '');
  render();
}

render();
</script>
</body>
</html>
"""


class ControlPanelHandler(BaseHTTPRequestHandler):
    def log_message(self, format: str, *args) -> None:  # noqa: A002
        return

    def _send_json(self, code: int, obj: dict) -> None:
        raw = json.dumps(obj, ensure_ascii=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def _send_bytes(self, code: int, content_type: str, data: bytes) -> None:
        self.send_response(code)
        self.send_header("Content-Type", content_type)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self) -> None:  # noqa: N802
        parsed = urlparse(self.path)
        path = parsed.path
        if path in ("/", "/index.html"):
            self._send_bytes(HTTPStatus.OK, "text/html; charset=utf-8", HTML_PAGE.encode("utf-8"))
            return
        if path in ("/sandbox", "/sandbox/"):
            self._send_bytes(HTTPStatus.OK, "text/html; charset=utf-8", SANDBOX_HTML.encode("utf-8"))
            return
        if path == "/api/state":
            self._send_json(HTTPStatus.OK, _collect_state())
            return
        if path == "/api/health":
            self._send_json(HTTPStatus.OK, _collect_health())
            return
        if path == "/replay.html":
            if REPORT_FILE.exists():
                self._send_bytes(
                    HTTPStatus.OK, "text/html; charset=utf-8", REPORT_FILE.read_bytes()
                )
            else:
                self._send_json(HTTPStatus.NOT_FOUND, {"error": "replay.html not generated yet"})
            return
        if path.startswith("/shots/"):
            name = path[len("/shots/") :]
            if not SAFE_SHOT_RE.match(name):
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": "invalid screenshot filename"})
                return
            target = (SHOTS_DIR / name).resolve()
            if target.parent != SHOTS_DIR.resolve() or not target.exists():
                self._send_json(HTTPStatus.NOT_FOUND, {"error": "screenshot not found"})
                return
            self._send_bytes(HTTPStatus.OK, "image/png", target.read_bytes())
            return
        self._send_json(HTTPStatus.NOT_FOUND, {"error": "not found"})

    def do_POST(self) -> None:  # noqa: N802
        path = urlparse(self.path).path
        length = int(self.headers.get("Content-Length", "0") or "0")
        if length > 64 * 1024:
            self._send_json(HTTPStatus.REQUEST_ENTITY_TOO_LARGE, {"error": "payload too large"})
            return
        body = self.rfile.read(length) if length > 0 else b"{}"
        try:
            payload = json.loads(body.decode("utf-8")) if body else {}
        except json.JSONDecodeError:
            self._send_json(HTTPStatus.BAD_REQUEST, {"error": "invalid JSON"})
            return

        if path == "/api/start":
            if STATE.is_running():
                self._send_json(HTTPStatus.CONFLICT, {"error": "a run is already in progress"})
                return
            try:
                argv, env, preview = _build_launch_spec(payload)
            except ValueError as exc:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": str(exc)})
                return
            STATE.append_log(f"[panel] launching: {preview}")
            proc = subprocess.Popen(  # noqa: S603
                argv,
                cwd=str(REPO_ROOT),
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                bufsize=1,
            )
            with STATE.lock:
                STATE.proc = proc
                STATE.last_exit_code = None
                STATE.last_started_at = time.time()
                STATE.last_command_preview = preview
            threading.Thread(target=_stream_process, args=(proc,), daemon=True).start()
            self._send_json(HTTPStatus.OK, {"ok": True})
            return

        if path == "/api/kill":
            PANEL_DIR.mkdir(parents=True, exist_ok=True)
            KILL_SWITCH_FILE.write_text("tripped via Omega Control Panel\n", encoding="utf-8")
            with STATE.lock:
                proc = STATE.proc
            if proc is not None and proc.poll() is None:
                proc.terminate()
            STATE.append_log("[panel] KILL SWITCH TRIPPED — halted run.")
            self._send_json(HTTPStatus.OK, {"ok": True})
            return

        if path == "/api/reset-kill":
            if KILL_SWITCH_FILE.exists():
                KILL_SWITCH_FILE.unlink()
            STATE.append_log("[panel] Kill Switch reset.")
            self._send_json(HTTPStatus.OK, {"ok": True})
            return

        if path == "/api/clear-macros":
            if MACRO_FILE.exists():
                MACRO_FILE.unlink()
            STATE.append_log("[panel] Cleared Alaya macro store.")
            self._send_json(HTTPStatus.OK, {"ok": True})
            return

        if path == "/api/clear-audit":
            if AUDIT_LOG.exists():
                AUDIT_LOG.unlink()
            STATE.append_log("[panel] Cleared Akashic audit log.")
            self._send_json(HTTPStatus.OK, {"ok": True})
            return

        if path == "/api/clear-run":
            if STATE.is_running():
                self._send_json(HTTPStatus.CONFLICT, {"error": "cannot clear run artifacts while running"})
                return
            self._send_json(HTTPStatus.OK, _clear_run_artifacts())
            return

        if path == "/api/build-release":
            if STATE.is_running():
                self._send_json(HTTPStatus.CONFLICT, {"error": "a task is already running"})
                return
            argv = [
                "cargo",
                "build",
                "--release",
                "--example",
                "live_dual_brain_ollama_demo",
                "--features",
                "computer-use",
            ]
            preview = "[build-release] " + " ".join(argv)
            STATE.append_log(f"[panel] launching: {preview}")
            proc = subprocess.Popen(  # noqa: S603
                argv,
                cwd=str(REPO_ROOT),
                env=os.environ.copy(),
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                bufsize=1,
            )
            with STATE.lock:
                STATE.proc = proc
                STATE.last_exit_code = None
                STATE.last_started_at = time.time()
                STATE.last_command_preview = preview
            threading.Thread(target=_stream_process, args=(proc,), daemon=True).start()
            self._send_json(HTTPStatus.OK, {"ok": True})
            return

        self._send_json(HTTPStatus.NOT_FOUND, {"error": "not found"})


def main() -> int:
    parser = argparse.ArgumentParser(description="Omega Local Control Panel (127.0.0.1 only)")
    parser.add_argument("--port", type=int, default=8787, help="Local TCP port (default: 8787)")
    args = parser.parse_args()
    PANEL_DIR.mkdir(parents=True, exist_ok=True)
    SHOTS_DIR.mkdir(parents=True, exist_ok=True)
    server = ThreadingHTTPServer(("127.0.0.1", args.port), ControlPanelHandler)
    print(f"Omega Control Panel listening on http://127.0.0.1:{args.port}")
    print("Press Ctrl+C to stop.")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nShutting down Omega Control Panel.")
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
