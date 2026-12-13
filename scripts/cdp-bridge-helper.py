#!/usr/bin/env python3
"""Minimal NDJSON Playwright/CDP bridge helper for Omega `SubprocessBrowserBridge`.

Usage (on Ubuntu / macOS / Windows with Playwright installed):
    pip install playwright && playwright install chromium
    python3 scripts/cdp-bridge-helper.py

Protocol: reads one JSON request per line from stdin (`snapshot_dom`, `navigate`,
`click`, `type_text`) and writes one JSON `BrowserBridgeResponse` per line to stdout.
"""

from __future__ import annotations

import hashlib
import json
import os
import sys
from urllib.parse import urlparse


def _dom_snapshot(page) -> dict:
    url = page.url or "about:blank"
    domain = (urlparse(url).hostname or "local").lower()
    title = page.title() or ""
    # Extract compact interactive element digest (no full-page pixel dump).
    summary = page.evaluate(
        """() => {
            const nodes = Array.from(document.querySelectorAll('a,button,input,textarea,select,[role="button"]'))
                .slice(0, 60)
                .map(el => `${el.tagName.toLowerCase()}#${el.id || ''}:${(el.innerText || el.value || el.name || '').slice(0, 32)}`);
            return nodes.join('|');
        }"""
    )
    digest_src = f"{domain}|{url}|{title}|{summary}".encode("utf-8", errors="replace")
    dom_hash = hashlib.sha256(digest_src).hexdigest()[:16]
    return {
        "ok": True,
        "domain": domain,
        "url": url,
        "dom_summary": f"title={title[:48]}",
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
                        page.goto(url, wait_until="domcontentloaded", timeout=15000)
                        resp = _dom_snapshot(page)
                    elif op == "click":
                        selector = req.get("selector")
                        if not isinstance(selector, str) or not selector.strip():
                            raise ValueError("click requires a non-empty selector")
                        page.locator(selector).first.click(timeout=5000)
                        resp = _dom_snapshot(page)
                    elif op == "type_text":
                        selector = req.get("selector")
                        text = req.get("text")
                        if not isinstance(selector, str) or not selector.strip():
                            raise ValueError("type_text requires a non-empty selector")
                        if not isinstance(text, str):
                            raise ValueError("type_text requires string text")
                        page.locator(selector).first.fill(text, timeout=5000)
                        resp = _dom_snapshot(page)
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
