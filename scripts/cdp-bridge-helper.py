#!/usr/bin/env python3
"""Minimal NDJSON Playwright/CDP bridge helper for Omega `SubprocessBrowserBridge`.

Usage (on Ubuntu / macOS / Windows with Playwright installed):
    pip install playwright && playwright install chromium
    python3 scripts/cdp-bridge-helper.py [--screenshot-dir ./shots]

Protocol: reads one JSON request per line from stdin (`snapshot_dom`, `navigate`,
`click`, `type_text`) and writes one JSON `BrowserBridgeResponse` per line to stdout.
"""

from __future__ import annotations

import hashlib
import json
import os
import sys
from urllib.parse import urlparse


def _parse_screenshot_dir(argv: list[str]) -> str | None:
    i = 1
    while i < len(argv):
        if argv[i] == "--screenshot-dir" and i + 1 < len(argv):
            val = argv[i + 1].strip()
            if val:
                return val
            i += 2
            continue
        if argv[i].startswith("--screenshot-dir="):
            val = argv[i].split("=", 1)[1].strip()
            if val:
                return val
        i += 1
    env_val = os.environ.get("OMEGA_CDP_SCREENSHOT_DIR", "").strip()
    return env_val or None


def _parse_nav_timeout_ms() -> int:
    raw = os.environ.get("OMEGA_CDP_NAV_TIMEOUT_MS", "").strip()
    if not raw:
        return 30000
    try:
        val = int(raw)
    except ValueError:
        return 30000
    return max(3000, min(120000, val))


def _parse_action_timeout_ms() -> int:
    raw = os.environ.get("OMEGA_CDP_ACTION_TIMEOUT_MS", "").strip()
    if not raw:
        return 15000
    try:
        val = int(raw)
    except ValueError:
        return 15000
    return max(3000, min(60000, val))


def _should_save_snapshot_screenshot(
    op: str, dom_hash: str, last_shot_hash: str | None
) -> bool:
    if op != "snapshot_dom":
        return True
    if not last_shot_hash:
        return True
    return dom_hash != last_shot_hash


def _save_screenshot(page, screenshot_dir: str | None, step_idx: int, op: str) -> None:
    if not screenshot_dir:
        return
    try:
        os.makedirs(screenshot_dir, exist_ok=True)
        safe_op = "".join(ch if ch.isalnum() or ch in ("_", "-") else "_" for ch in op)
        out_path = os.path.join(screenshot_dir, f"step_{step_idx:03d}_{safe_op}.png")
        page.screenshot(path=out_path, timeout=10000)
        sys.stderr.write(f"[cdp-bridge] saved screenshot: {out_path}\n")
        sys.stderr.flush()
    except Exception as exc:  # noqa: BLE001
        sys.stderr.write(f"[cdp-bridge] screenshot failed: {exc}\n")
        sys.stderr.flush()


def _dom_snapshot(page) -> dict:
    url = page.url or "about:blank"
    domain = (urlparse(url).hostname or "local").lower()
    title = (page.title() or "").replace("\n", " ").strip()
    # Extract compact interactive element digest for hashing + bounded UI preview for FastActor.
    dom_info = page.evaluate(
        """() => {
            const els = Array.from(document.querySelectorAll('a,button,input,textarea,select,[role="button"]'));
            const hashNodes = els.slice(0, 60).map(el =>
                `${el.tagName.toLowerCase()}#${el.id || ''}:${(el.innerText || el.value || el.name || '').slice(0, 32)}`
            );
            const uiItems = [];
            for (const el of els) {
                if (uiItems.length >= 15) break;
                const style = window.getComputedStyle(el);
                if (style && (style.display === 'none' || style.visibility === 'hidden')) continue;
                const tag = el.tagName.toLowerCase();
                const id = el.id ? `#${el.id}` : '';
                const nameAttr = (!el.id && el.getAttribute('name')) ? `[name="${el.getAttribute('name')}"]` : '';
                const rawLabel = (el.innerText || el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.value || '').replace(/\\s+/g, ' ').trim().slice(0, 28);
                const href = tag === 'a' ? (el.getAttribute('href') || '').trim().slice(0, 40) : '';
                if (!id && !nameAttr && !rawLabel && !href) continue;
                let item = `${tag}${id}${nameAttr}`;
                if (rawLabel) item += `:${rawLabel}`;
                if (href) item += `(${href})`;
                uiItems.push(item);
            }
            return { hashSummary: hashNodes.join('|'), uiPreview: uiItems.join('; ') };
        }"""
    )
    summary = dom_info.get("hashSummary", "") if isinstance(dom_info, dict) else ""
    ui_preview = dom_info.get("uiPreview", "") if isinstance(dom_info, dict) else ""
    digest_src = f"{domain}|{url}|{title}|{summary}".encode("utf-8", errors="replace")
    dom_hash = hashlib.sha256(digest_src).hexdigest()[:16]
    dom_summary = f"title={title[:48]} | url={url[:80]}"
    if ui_preview:
        dom_summary = f"{dom_summary} | ui={ui_preview}"
    dom_summary = dom_summary[:600]
    return {
        "ok": True,
        "domain": domain,
        "url": url,
        "dom_summary": dom_summary,
        "dom_hash": dom_hash,
    }


def main() -> int:
    try:
        from playwright.sync_api import sync_playwright
    except ImportError:
        sys.stderr.write(
            "playwright is not installed; run `pip install playwright && playwright install chromium`\n"
        )
        return 1

    screenshot_dir = _parse_screenshot_dir(sys.argv)
    nav_timeout_ms = _parse_nav_timeout_ms()
    action_timeout_ms = _parse_action_timeout_ms()
    step_idx = 0
    last_shot_hash: str | None = None

    with sync_playwright() as pw:
        headless = os.environ.get("OMEGA_CDP_HEADLESS", "1").strip().lower() not in (
            "0",
            "false",
            "no",
        )
        browser = pw.chromium.launch(headless=headless)
        page = browser.new_page()
        try:
            for raw in sys.stdin:
                line = raw.strip()
                if not line:
                    continue
                try:
                    req = json.loads(line)
                    op = req.get("op")
                    if op == "snapshot_dom":
                        resp = _dom_snapshot(page)
                        dom_hash = str(resp.get("dom_hash", ""))
                        if _should_save_snapshot_screenshot("snapshot_dom", dom_hash, last_shot_hash):
                            step_idx += 1
                            _save_screenshot(page, screenshot_dir, step_idx, "snapshot_dom")
                            last_shot_hash = dom_hash
                    elif op == "navigate":
                        url = req.get("url")
                        parsed = urlparse(url) if isinstance(url, str) else None
                        if (
                            not parsed
                            or parsed.scheme.lower() not in ("http", "https")
                            or not parsed.hostname
                        ):
                            raise ValueError(
                                "navigate requires an http:// or https:// URL with a valid host"
                            )
                        page.goto(url, wait_until="domcontentloaded", timeout=nav_timeout_ms)
                        resp = _dom_snapshot(page)
                        step_idx += 1
                        _save_screenshot(page, screenshot_dir, step_idx, "navigate")
                        last_shot_hash = str(resp.get("dom_hash", ""))
                    elif op == "click":
                        selector = req.get("selector")
                        if not isinstance(selector, str) or not selector.strip():
                            raise ValueError("click requires a non-empty selector")
                        page.locator(selector).first.click(timeout=action_timeout_ms)
                        resp = _dom_snapshot(page)
                        step_idx += 1
                        _save_screenshot(page, screenshot_dir, step_idx, "click")
                        last_shot_hash = str(resp.get("dom_hash", ""))
                    elif op == "type_text":
                        selector = req.get("selector")
                        text = req.get("text")
                        if not isinstance(selector, str) or not selector.strip():
                            raise ValueError("type_text requires a non-empty selector")
                        if not isinstance(text, str):
                            raise ValueError("type_text requires string text")
                        page.locator(selector).first.fill(text, timeout=action_timeout_ms)
                        resp = _dom_snapshot(page)
                        step_idx += 1
                        _save_screenshot(page, screenshot_dir, step_idx, "type_text")
                        last_shot_hash = str(resp.get("dom_hash", ""))
                    else:
                        resp = {
                            "ok": False,
                            "domain": "bridge",
                            "url": page.url or "",
                            "dom_summary": "",
                            "dom_hash": "",
                            "error": f"unsupported op: {op}",
                        }
                except Exception as exc:  # noqa: BLE001
                    sys.stderr.write(f"[cdp-bridge] op error: {exc}\n")
                    sys.stderr.flush()
                    resp = {
                        "ok": False,
                        "domain": (urlparse(page.url or "").hostname or "bridge").lower(),
                        "url": page.url or "",
                        "dom_summary": "",
                        "dom_hash": "",
                        "error": str(exc),
                    }
                sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
                sys.stdout.flush()
        finally:
            browser.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
