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
import datetime as dt
import importlib.util
import json
import os
import re
import subprocess
import sys
import threading
import time
import webbrowser
from collections import deque
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import URLError
from urllib.parse import parse_qs, urlparse
from urllib.request import urlopen

REPO_ROOT = Path(__file__).resolve().parent.parent
PANEL_DIR = REPO_ROOT / ".omega-panel"
SHOTS_DIR = PANEL_DIR / "shots"
AUDIT_LOG = PANEL_DIR / "audit.jsonl"
MACRO_FILE = PANEL_DIR / "macros.json"
REPORT_FILE = PANEL_DIR / "replay.html"
KILL_SWITCH_FILE = PANEL_DIR / "KILL_SWITCH"
LESSONS_FILE = PANEL_DIR / "lessons.md"
LESSONS_STAGING_FILE = PANEL_DIR / "lessons_staging.json"
L1_HEALTH_FILE = PANEL_DIR / "l1_lesson_health.json"
EVAL_HISTORY_FILE = PANEL_DIR / "eval_history.json"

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
        self.last_run_meta: dict | None = None
        self.eval_running: bool = False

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

    raw_expect = str(payload.get("expect_text", "")).strip()
    expect_signals = [
        _reject_corrupted_input(tok.strip(), "expect_text")
        for tok in raw_expect.split(",")
        if tok.strip()
    ]

    steps = _validate_bounded_int(payload.get("steps"), "steps", 1, 20, 1)
    timeout_secs = _validate_bounded_int(payload.get("timeout_secs"), "timeout_secs", 1, 600, 120)
    hold_secs = _validate_bounded_int(payload.get("hold_secs"), "hold_secs", 0, 300, 10)

    enable_local = bool(payload.get("enable_local", True))
    enable_remote_1 = bool(payload.get("enable_remote_1", True))
    enable_remote_2 = bool(payload.get("enable_remote_2", True))

    fast_model = (
        _reject_corrupted_input(str(payload.get("ollama_model", "")).strip(), "ollama_model")
        if enable_local
        else ""
    )
    slow_model = (
        _reject_corrupted_input(str(payload.get("slow_model", "")).strip(), "slow_model")
        if enable_remote_1
        else ""
    )
    slow_base_url = (
        _reject_corrupted_input(str(payload.get("slow_base_url", "")).strip(), "slow_base_url")
        if enable_remote_1
        else ""
    )
    slow_key_env = str(payload.get("slow_api_key_env", "")).strip() if enable_remote_1 else ""
    slow_key_secret = str(payload.get("slow_api_key_secret", "")).strip() if enable_remote_1 else ""

    backup_model = (
        _reject_corrupted_input(str(payload.get("backup_slow_model", "")).strip(), "backup_slow_model")
        if enable_remote_2
        else ""
    )
    backup_base_url = (
        _reject_corrupted_input(str(payload.get("backup_slow_base_url", "")).strip(), "backup_slow_base_url")
        if enable_remote_2
        else ""
    )
    backup_key_env = str(payload.get("backup_slow_api_key_env", "")).strip() if enable_remote_2 else ""
    backup_key_secret = str(payload.get("backup_slow_api_key_secret", "")).strip() if enable_remote_2 else ""

    # If Remote 1 is toggled off while Remote 2 is toggled on, promote Remote 2 to primary slow slot.
    if not enable_remote_1 and enable_remote_2 and backup_model:
        slow_model, slow_base_url, slow_key_env, slow_key_secret = (
            backup_model,
            backup_base_url,
            backup_key_env,
            backup_key_secret,
        )
        backup_model, backup_base_url, backup_key_env, backup_key_secret = "", "", "", ""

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
    for sig in expect_signals:
        argv.extend(["--expect-text", sig])
    argv.extend(["--steps", str(steps)])
    argv.extend(["--timeout-secs", str(timeout_secs)])
    argv.extend(["--hold-secs", str(hold_secs)])
    argv.extend(["--macro-file", str(MACRO_FILE)])
    argv.extend(["--screenshot-dir", str(SHOTS_DIR)])
    argv.extend(["--audit-log", str(AUDIT_LOG)])
    argv.extend(["--report", str(REPORT_FILE)])
    argv.extend(["--kill-switch", str(KILL_SWITCH_FILE)])
    argv.extend(["--lessons-file", str(LESSONS_FILE)])

    preview = f"[{runner_mode}] " + " ".join(argv)
    return argv, env, preview


def _resolve_slot_key(secret: str, key_env: str, env: dict[str, str], fallback_env: str) -> str:
    if secret.strip():
        return secret.strip()
    if key_env.strip():
        return env.get(key_env.strip(), "").strip()
    return env.get(fallback_env, "").strip()


def _build_run_meta(payload: dict, env: dict[str, str]) -> dict:
    raw_domains = str(payload.get("allow_domains", "example.com")).strip()
    domains = [d.strip() for d in raw_domains.split(",") if d.strip()] or ["example.com"]
    goal = str(payload.get("goal", "")).strip() or "open example.com"
    auto_reflect = bool(payload.get("auto_reflect", True))
    reflect_source = str(payload.get("reflect_source", "auto")).strip().lower() or "auto"
    if reflect_source not in ("auto", "remote_1", "remote_2", "local"):
        reflect_source = "auto"

    enable_local = bool(payload.get("enable_local", True))
    enable_remote_1 = bool(payload.get("enable_remote_1", True))
    enable_remote_2 = bool(payload.get("enable_remote_2", True))

    fast_model = str(payload.get("ollama_model", "")).strip()
    slow_model = str(payload.get("slow_model", "")).strip()
    slow_base_url = str(payload.get("slow_base_url", "")).strip()
    slow_key_env = str(payload.get("slow_api_key_env", "")).strip()
    slow_key_secret = str(payload.get("slow_api_key_secret", "")).strip()

    backup_model = str(payload.get("backup_slow_model", "")).strip()
    backup_base_url = str(payload.get("backup_slow_base_url", "")).strip()
    backup_key_env = str(payload.get("backup_slow_api_key_env", "")).strip()
    backup_key_secret = str(payload.get("backup_slow_api_key_secret", "")).strip()

    slot_map: dict[str, dict] = {}
    if slow_model:
        slot_map["remote_1"] = {
            "label": f"remote_1:{slow_model}",
            "base_url": slow_base_url or "http://127.0.0.1:11434/v1",
            "model": slow_model,
            "api_key": _resolve_slot_key(slow_key_secret, slow_key_env, env, "OMEGA_PRIMARY_SLOW_KEY"),
            "enabled": enable_remote_1,
        }
    if backup_model:
        slot_map["remote_2"] = {
            "label": f"remote_2:{backup_model}",
            "base_url": backup_base_url or "http://127.0.0.1:11434/v1",
            "model": backup_model,
            "api_key": _resolve_slot_key(backup_key_secret, backup_key_env, env, "OMEGA_BACKUP_SLOW_KEY"),
            "enabled": enable_remote_2,
        }
    if fast_model:
        slot_map["local"] = {
            "label": f"local:{fast_model}",
            "base_url": "http://127.0.0.1:11434/v1",
            "model": fast_model,
            "api_key": "",
            "enabled": enable_local,
        }

    candidates: list[dict] = []
    if reflect_source == "auto":
        for key in ("remote_1", "remote_2", "local"):
            item = slot_map.get(key)
            if item and item["enabled"]:
                candidates.append(item)
    else:
        chosen = slot_map.get(reflect_source)
        if chosen:
            candidates.append(chosen)

    return {
        "goal": goal,
        "domain": domains[0],
        "domains": domains,
        "auto_reflect": auto_reflect,
        "reflect_source": reflect_source,
        "reflect_candidates": candidates,
    }


def _load_eval_module():
    script_path = REPO_ROOT / "scripts" / "eval-benchmark.py"
    spec = importlib.util.spec_from_file_location("omega_eval_benchmark", script_path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"unable to load eval benchmark script at {script_path}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _run_eval_suite_background(payload: dict, base_url: str) -> None:
    try:
        eval_mod = _load_eval_module()
        suite = eval_mod.build_default_sandbox_suite(base_url)
        label = str(payload.get("label") or "").strip() or dt.datetime.now(dt.timezone.utc).strftime("eval-%H%M%S")
        STATE.append_log(f"[eval] Starting fixed sandbox exam suite ({len(suite)} tasks, label={label})...")
        task_results = eval_mod.run_suite_with_panel_builder(
            suite,
            build_launch_spec,
            payload,
            repo_root=REPO_ROOT,
            log_cb=STATE.append_log,
        )
        report = eval_mod.summarize_suite_results(task_results, label=label)
        saved = eval_mod.record_eval_run(EVAL_HISTORY_FILE, report)
        sel = saved.get("selection") or {}
        STATE.append_log(
            f"[eval] Completed: score={saved.get('avg_score')}/100, "
            f"pass={saved.get('passed_tasks')}/{saved.get('total_tasks')}, "
            f"verdict={sel.get('verdict')} ({sel.get('reason')})"
        )
    except Exception as exc:  # noqa: BLE001
        STATE.append_log(f"[eval] Benchmark error: {exc}")
    finally:
        with STATE.lock:
            STATE.eval_running = False


def _load_reflect_module():
    script_path = REPO_ROOT / "scripts" / "reflect-lessons.py"
    spec = importlib.util.spec_from_file_location("omega_reflect_lessons", script_path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"unable to load reflection script at {script_path}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _run_post_reflection(
    run_meta: dict | None,
    *,
    exit_code: int | None = 0,
    force: bool = False,
) -> dict:
    meta = run_meta or {}
    with STATE.lock:
        logs = list(STATE.logs)
    stop_outcome = _detect_stop_outcome(logs, False, KILL_SWITCH_FILE.exists(), exit_code)
    outcome_label = (stop_outcome or {}).get("kind") or ("completed" if exit_code == 0 else "error")
    reflect_mod = _load_reflect_module()
    return reflect_mod.reflect_and_stage(
        AUDIT_LOG,
        LESSONS_STAGING_FILE,
        LESSONS_FILE,
        domain=str(meta.get("domain") or "global"),
        goal=str(meta.get("goal") or ""),
        outcome=str(outcome_label),
        exit_code=exit_code,
        stop_outcome=stop_outcome,
        force=force,
        llm_candidates=list(meta.get("reflect_candidates") or []),
        allow_heuristic_fallback=True,
    )


def _stream_process(proc: subprocess.Popen[str], run_meta: dict | None = None) -> None:
    try:
        assert proc.stdout is not None
        for line in proc.stdout:
            STATE.append_log(line)
        code = proc.wait()
        with STATE.lock:
            STATE.last_exit_code = code
        STATE.append_log(f"[panel] process exited with code {code}")
        if run_meta:
            try:
                reflect_mod = _load_reflect_module()
                l1_res = reflect_mod.evaluate_l1_lessons_after_run(
                    AUDIT_LOG,
                    LESSONS_FILE,
                    L1_HEALTH_FILE,
                    domain=str(run_meta.get("domain") or "global"),
                    exit_code=code,
                    stop_outcome=_detect_stop_outcome(STATE.snapshot()["logs"], code),
                )
                for ev in l1_res.get("promoted") or []:
                    STATE.append_log(f"[panel] L1 Shadow -> Active promoted ({ev.get('domain')}): {ev.get('text')}")
                for ev in l1_res.get("rolled_back") or []:
                    STATE.append_log(f"[panel] L1 Auto-Rollback ({ev.get('domain')}): {ev.get('reason')} | {ev.get('text')}")
                if l1_res.get("l2_blocked_promotions"):
                    STATE.append_log(
                        f"[panel] L2 write-mutex blocked {l1_res['l2_blocked_promotions']} L1 shadow promotion(s)."
                    )
            except Exception as l1_exc:  # noqa: BLE001
                STATE.append_log(f"[panel] L1 lesson evaluation warning: {l1_exc}")
        if run_meta and run_meta.get("auto_reflect"):
            try:
                res = _run_post_reflection(run_meta, exit_code=code, force=False)
                if res.get("staged"):
                    entry = res.get("entry") or {}
                    cnt = len(entry.get("lessons") or [])
                    STATE.append_log(
                        f"[panel] Post-run reflection staged {cnt} lesson(s) for review "
                        f"(domain={entry.get('domain')}, trigger={entry.get('trigger_reason')}, model={entry.get('model')})."
                    )
                else:
                    STATE.append_log(
                        f"[panel] Post-run reflection skipped ({res.get('reason', 'unknown')})."
                    )
            except Exception as ref_exc:  # noqa: BLE001
                STATE.append_log(f"[panel] Post-run reflection warning: {ref_exc}")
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
            "DEEPSEEK_API_KEY": bool(os.environ.get("DEEPSEEK_API_KEY", "").strip()),
            "OPENAI_API_KEY": bool(os.environ.get("OPENAI_API_KEY", "").strip()),
            "OPENROUTER_API_KEY": bool(os.environ.get("OPENROUTER_API_KEY", "").strip()),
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
            "DEEPSEEK_API_KEY": bool(os.environ.get("DEEPSEEK_API_KEY", "").strip()),
            "OPENAI_API_KEY": bool(os.environ.get("OPENAI_API_KEY", "").strip()),
            "OPENROUTER_API_KEY": bool(os.environ.get("OPENROUTER_API_KEY", "").strip()),
        },
        "has_replay": REPORT_FILE.exists(),
        "records": records,
        "macros": macros,
        "lessons_approved": _load_reflect_module().parse_lessons_md(LESSONS_FILE),
        "lessons_staging": _load_reflect_module().load_staging(LESSONS_STAGING_FILE),
        "l1_health": _load_reflect_module().load_l1_health(L1_HEALTH_FILE),
        "eval_running": STATE.eval_running,
        "eval_history": _load_eval_module().load_eval_history(EVAL_HISTORY_FILE),
        "screenshots": shots,
        "logs": logs,
    }



def _load_dpo_exporter():
    script_path = REPO_ROOT / "scripts" / "export-dpo-dataset.py"
    spec = importlib.util.spec_from_file_location("omega_dpo_exporter", script_path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"unable to load exporter script at {script_path}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _export_dataset_jsonl(fmt: str) -> tuple[bytes, int]:
    fmt_clean = (fmt or "dpo").strip().lower()
    if fmt_clean not in ("dpo", "sft"):
        raise ValueError("format must be 'dpo' or 'sft'")
    if not AUDIT_LOG.exists():
        raise FileNotFoundError("audit.jsonl not found yet")
    exporter = _load_dpo_exporter()
    records = exporter.load_audit_records(AUDIT_LOG)
    rows = exporter.extract_dpo_pairs(records) if fmt_clean == "dpo" else exporter.extract_sft_examples(records)
    payload = "".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows).encode("utf-8")
    return payload, len(rows)


UI_DIR = Path(__file__).resolve().parent / "control_panel_ui"


def _load_ui_template(filename: str) -> str:
    return (UI_DIR / filename).read_text(encoding="utf-8")


HTML_PAGE = _load_ui_template("index.html")
SANDBOX_HTML = _load_ui_template("sandbox.html")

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
        if path == "/api/export-dataset":
            qs = parse_qs(parsed.query)
            fmt = (qs.get("format", ["dpo"])[0] or "dpo").strip().lower()
            try:
                raw, count = _export_dataset_jsonl(fmt)
            except ValueError as exc:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": str(exc)})
                return
            except FileNotFoundError as exc:
                self._send_json(HTTPStatus.NOT_FOUND, {"error": str(exc)})
                return
            self.send_response(HTTPStatus.OK)
            self.send_header("Content-Type", "application/x-ndjson; charset=utf-8")
            self.send_header("Content-Disposition", f'attachment; filename="omega-{fmt}.jsonl"')
            self.send_header("X-Omega-Record-Count", str(count))
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            return
        if path == "/api/lessons-file":
            if not LESSONS_FILE.exists():
                self._send_json(HTTPStatus.NOT_FOUND, {"error": "lessons.md not created yet"})
                return
            raw = LESSONS_FILE.read_bytes()
            self.send_response(HTTPStatus.OK)
            self.send_header("Content-Type", "text/markdown; charset=utf-8")
            self.send_header("Content-Disposition", 'attachment; filename="omega-lessons.md"')
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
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
            run_meta = _build_run_meta(payload, env)
            with STATE.lock:
                STATE.proc = proc
                STATE.last_exit_code = None
                STATE.last_started_at = time.time()
                STATE.last_command_preview = preview
                STATE.last_run_meta = run_meta
            threading.Thread(target=_stream_process, args=(proc, run_meta), daemon=True).start()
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

        if path == "/api/eval":
            with STATE.lock:
                busy = STATE.is_running() or STATE.eval_running
                if not busy:
                    STATE.eval_running = True
            if busy:
                self._send_json(HTTPStatus.CONFLICT, {"error": "another run or benchmark is already in progress"})
                return
            host = self.headers.get("Host") or f"127.0.0.1:{self.server.server_port}"
            base_url = f"http://{host}"
            threading.Thread(
                target=_run_eval_suite_background,
                args=(dict(payload), base_url),
                daemon=True,
            ).start()
            self._send_json(HTTPStatus.ACCEPTED, {"ok": True, "started": True})
            return

        if path == "/api/reflect":
            if STATE.is_running():
                self._send_json(HTTPStatus.CONFLICT, {"error": "cannot reflect while run is in progress"})
                return
            with STATE.lock:
                meta = dict(STATE.last_run_meta or {})
                exit_code = STATE.last_exit_code
            if any(
                k in payload
                for k in (
                    "ollama_model",
                    "slow_model",
                    "backup_slow_model",
                    "reflect_source",
                    "enable_local",
                    "enable_remote_1",
                    "enable_remote_2",
                )
            ):
                meta = _build_run_meta(payload, os.environ.copy())
            if payload.get("domain"):
                meta["domain"] = str(payload["domain"])
            if payload.get("goal"):
                meta["goal"] = str(payload["goal"])
            try:
                res = _run_post_reflection(meta, exit_code=exit_code, force=True)
            except Exception as exc:  # noqa: BLE001
                self._send_json(HTTPStatus.INTERNAL_SERVER_ERROR, {"error": str(exc)})
                return
            if res.get("staged"):
                entry = res.get("entry") or {}
                STATE.append_log(
                    f"[panel] Manual reflection staged {len(entry.get('lessons') or [])} lesson(s) for review."
                )
            self._send_json(HTTPStatus.OK, res)
            return

        if path == "/api/lessons/approve":
            entry_id = str(payload.get("id") or "").strip()
            if not entry_id:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": "missing staging entry id"})
                return
            lesson_index = payload.get("lesson_index")
            if lesson_index is not None:
                try:
                    lesson_index = int(lesson_index)
                except (TypeError, ValueError):
                    self._send_json(HTTPStatus.BAD_REQUEST, {"error": "invalid lesson_index"})
                    return
            try:
                res = _load_reflect_module().approve_staged_lesson(
                    LESSONS_STAGING_FILE, LESSONS_FILE, entry_id, lesson_index=lesson_index
                )
            except (KeyError, ValueError) as exc:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": str(exc)})
                return
            STATE.append_log(f"[panel] Approved {res.get('approved', 0)} lesson(s) into lessons.md (L1 Shadow).")
            self._send_json(HTTPStatus.OK, res)
            return

        if path == "/api/lessons/discard":
            entry_id = str(payload.get("id") or "").strip()
            if not entry_id:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": "missing staging entry id"})
                return
            lesson_index = payload.get("lesson_index")
            if lesson_index is not None:
                try:
                    lesson_index = int(lesson_index)
                except (TypeError, ValueError):
                    self._send_json(HTTPStatus.BAD_REQUEST, {"error": "invalid lesson_index"})
                    return
            try:
                res = _load_reflect_module().discard_staged_lesson(
                    LESSONS_STAGING_FILE, entry_id, lesson_index=lesson_index
                )
            except (KeyError, ValueError) as exc:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": str(exc)})
                return
            STATE.append_log("[panel] Discarded staged lesson(s).")
            self._send_json(HTTPStatus.OK, res)
            return

        if path == "/api/lessons/status":
            try:
                idx = int(payload.get("index"))
            except (TypeError, ValueError):
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": "invalid lesson index"})
                return
            new_st = str(payload.get("status") or "").strip().lower()
            try:
                res = _load_reflect_module().set_lesson_status(LESSONS_FILE, idx, new_st)
            except ValueError as exc:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": str(exc)})
                return
            STATE.append_log(f"[panel] Updated lesson #{idx} L1 status -> {new_st}.")
            self._send_json(HTTPStatus.OK, res)
            return

        if path == "/api/lessons/delete":
            try:
                idx = int(payload.get("index"))
            except (TypeError, ValueError):
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": "invalid lesson index"})
                return
            try:
                res = _load_reflect_module().delete_approved_lesson(LESSONS_FILE, idx)
            except ValueError as exc:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": str(exc)})
                return
            STATE.append_log("[panel] Deleted an approved lesson from lessons.md.")
            self._send_json(HTTPStatus.OK, res)
            return

        self._send_json(HTTPStatus.NOT_FOUND, {"error": "not found"})


def build_panel_urls(port: int, *, sandbox: bool = False) -> dict[str, str]:
    base = f"http://127.0.0.1:{port}"
    return {
        "panel_url": f"{base}/",
        "sandbox_url": f"{base}/sandbox",
        "launch_url": f"{base}/sandbox" if sandbox else f"{base}/",
    }


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Omega Local Control Panel (127.0.0.1 only)")
    parser.add_argument("--port", type=int, default=8787, help="Local TCP port (default: 8787)")
    parser.add_argument(
        "--open",
        action="store_true",
        help="Automatically open the control panel in the default browser",
    )
    parser.add_argument(
        "--sandbox",
        action="store_true",
        help="Target the offline /sandbox arena when printing or opening the launch URL",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_arg_parser().parse_args(argv)
    PANEL_DIR.mkdir(parents=True, exist_ok=True)
    SHOTS_DIR.mkdir(parents=True, exist_ok=True)
    server = ThreadingHTTPServer(("127.0.0.1", args.port), ControlPanelHandler)
    urls = build_panel_urls(args.port, sandbox=args.sandbox)
    print(f"Omega Control Panel listening on {urls['panel_url']}")
    print(f"Offline Sandbox Arena:           {urls['sandbox_url']}")
    print("Press Ctrl+C to stop.")
    if args.open and os.environ.get("OMEGA_NO_BROWSER", "").strip() != "1":
        threading.Timer(0.35, lambda: webbrowser.open(urls["launch_url"])).start()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nShutting down Omega Control Panel.")
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
