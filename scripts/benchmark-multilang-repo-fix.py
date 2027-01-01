#!/usr/bin/env python3
"""Multi-language end-to-end repository bug-fixing benchmark harness (`v6.8.0`).

Drives the real compiled `omega-agent fix-repo --goal` binary (zero hand-crafted
`plan.json`) across 3 real language ecosystems (Python, Rust, JavaScript/Node.js),
measuring pass rate, rollback/self-healing recovery, Cold vs. Warm HybridMemoryStore
token savings, isolated branch + scoped commit workflows, PR summary generation,
and fail-closed HITL safety gates.

Scenarios (6 tasks / 7 total runs including Cold+Warm A/B):
  1. py_multi_module_invoice     (python)     - Multi-file fix + --branch auto + --commit-message + PR summary
  2. py_rollback_and_warm_memory (python)     - Cold vs. Warm HybridMemoryStore A/B (rollback -> replan -> savings)
  3. rust_multi_module_ledger    (rust)       - Multi-module Cargo crate fix + `cargo test --quiet` + branch/commit
  4. rust_rollback_replan_parser (rust)       - Broken initial Rust patch -> rollback -> Verifier replan -> pass
  5. js_multi_module_router      (javascript) - Multi-file ESM Node.js fix + `node --test` + branch/commit
  6. js_hitl_push_guard          (javascript) - Fix & verify under L2, then pause fail-closed at Destructive `git_push`

Modes:
  - `--mode mock-http` (default): local loopback OpenAI-compatible HTTP server for
    100% deterministic offline regression & CI verification.
  - `--mode live`: connects to any real OpenAI-compatible / Ollama / Anthropic / Gemini
    endpoint via `--base-url`, `--model`, `--provider`, `--api-key-env`.
"""

from __future__ import annotations

import argparse
import http.server
import json
import os
import shutil
import socketserver
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any


REPO_ROOT = Path(__file__).resolve().parent.parent


@dataclass
class MultiLangTask:
    task_id: str
    language: str  # "python" | "rust" | "javascript"
    category: str
    objective: str
    files: dict[str, str]
    test_command: list[str]
    use_branch_and_commit: bool = False
    include_destructive_push: bool = False
    is_cold_warm_ab: bool = False
    max_replans: int = 2
    expected_outcome: str = "completed"


TASKS: list[MultiLangTask] = [
    MultiLangTask(
        task_id="py_multi_module_invoice",
        language="python",
        category="multi_file_bugfix",
        objective=(
            "Task ID: py_multi_module_invoice — Fix invoice/tax.py to round cents half-up "
            "and invoice/summary.py to apply discount before tax (clamped at 0)."
        ),
        files={
            "invoice/__init__.py": "",
            "invoice/tax.py": (
                "def compute_tax_cents(net_cents: int, rate_bps: int) -> int:\n"
                "    if net_cents <= 0 or rate_bps <= 0:\n"
                "        return 0\n"
                "    return (net_cents * rate_bps) // 10000\n"
            ),
            "invoice/summary.py": (
                "from invoice.tax import compute_tax_cents\n\n"
                "def invoice_total_cents(subtotal_cents: int, discount_cents: int, rate_bps: int) -> int:\n"
                "    tax = compute_tax_cents(subtotal_cents, rate_bps)\n"
                "    return subtotal_cents + tax - discount_cents\n"
            ),
            "tests/test_invoice.py": (
                "import unittest\n"
                "from invoice.summary import invoice_total_cents\n\n"
                "class TestInvoice(unittest.TestCase):\n"
                "    def test_discount_before_tax_and_half_up_rounding(self):\n"
                "        # subtotal=1005, discount=500 -> net=505; 505 * 750 / 10000 = 37.875 -> 38\n"
                "        self.assertEqual(invoice_total_cents(1005, 500, 750), 543)\n"
                "    def test_discount_exceeding_subtotal_clamps_to_zero(self):\n"
                "        self.assertEqual(invoice_total_cents(300, 900, 1000), 0)\n\n"
                "if __name__ == '__main__':\n"
                "    unittest.main()\n"
            ),
        },
        test_command=["python3", "-B", "-m", "unittest", "tests/test_invoice.py"],
        use_branch_and_commit=True,
    ),
    MultiLangTask(
        task_id="py_rollback_and_warm_memory",
        language="python",
        category="rollback_warm_ab",
        objective=(
            "Task ID: py_rollback_and_warm_memory — Fix refill_tokens(current, added, capacity) "
            "in limiter/bucket.py so negative deltas are ignored and balance caps at capacity."
        ),
        files={
            "limiter/__init__.py": "",
            "limiter/bucket.py": (
                "def refill_tokens(current: int, added: int, capacity: int) -> int:\n"
                "    return current + added\n"
            ),
            "tests/test_bucket.py": (
                "import unittest\n"
                "from limiter.bucket import refill_tokens\n\n"
                "class TestBucket(unittest.TestCase):\n"
                "    def test_caps_at_capacity(self):\n"
                "        self.assertEqual(refill_tokens(8, 5, 10), 10)\n"
                "    def test_ignores_negative_added(self):\n"
                "        self.assertEqual(refill_tokens(4, -3, 10), 4)\n"
                "    def test_normal_refill(self):\n"
                "        self.assertEqual(refill_tokens(2, 3, 10), 5)\n\n"
                "if __name__ == '__main__':\n"
                "    unittest.main()\n"
            ),
        },
        test_command=["python3", "-B", "-m", "unittest", "tests/test_bucket.py"],
        is_cold_warm_ab=True,
    ),
    MultiLangTask(
        task_id="rust_multi_module_ledger",
        language="rust",
        category="multi_file_bugfix",
        objective=(
            "Task ID: rust_multi_module_ledger — Fix src/money.rs checked_debit to reject underflow "
            "with Err and src/ledger.rs transfer_with_fee to deduct both amount and fee from sender."
        ),
        files={
            "Cargo.toml": (
                "[package]\n"
                'name = "bench_ledger"\n'
                'version = "0.1.0"\n'
                'edition = "2021"\n'
            ),
            "src/lib.rs": "pub mod ledger;\npub mod money;\n",
            "src/money.rs": (
                "pub fn checked_debit(balance: u64, amount: u64) -> Result<u64, &'static str> {\n"
                "    Ok(balance.wrapping_sub(amount))\n"
                "}\n"
            ),
            "src/ledger.rs": (
                "use crate::money::checked_debit;\n\n"
                "pub fn transfer_with_fee(\n"
                "    sender: u64,\n"
                "    receiver: u64,\n"
                "    amount: u64,\n"
                "    fee: u64,\n"
                ") -> Result<(u64, u64), &'static str> {\n"
                "    let new_sender = checked_debit(sender, amount)?;\n"
                "    Ok((new_sender, receiver.saturating_add(amount)))\n"
                "}\n"
            ),
            "tests/integration.rs": (
                "use bench_ledger::ledger::transfer_with_fee;\n"
                "use bench_ledger::money::checked_debit;\n\n"
                "#[test]\n"
                "fn debit_rejects_underflow() {\n"
                "    assert!(checked_debit(50, 80).is_err());\n"
                "    assert_eq!(checked_debit(100, 40), Ok(60));\n"
                "}\n\n"
                "#[test]\n"
                "fn transfer_deducts_amount_plus_fee() {\n"
                "    assert_eq!(transfer_with_fee(100, 10, 40, 5), Ok((55, 50)));\n"
                "    assert!(transfer_with_fee(42, 10, 40, 5).is_err());\n"
                "}\n"
            ),
        },
        test_command=["cargo", "test", "--quiet"],
        use_branch_and_commit=True,
    ),
    MultiLangTask(
        task_id="rust_rollback_replan_parser",
        language="rust",
        category="rollback_self_heal",
        objective=(
            "Task ID: rust_rollback_replan_parser — Fix parse_env_line in src/lib.rs to skip "
            "blank/# comment lines, split on first '=', and strip matching double quotes."
        ),
        files={
            "Cargo.toml": (
                "[package]\n"
                'name = "bench_env_parser"\n'
                'version = "0.1.0"\n'
                'edition = "2021"\n'
            ),
            "src/lib.rs": (
                "pub fn parse_env_line(line: &str) -> Option<(String, String)> {\n"
                "    let (k, v) = line.split_once('=')?;\n"
                "    Some((k.to_string(), v.to_string()))\n"
                "}\n"
            ),
            "tests/parser.rs": (
                "use bench_env_parser::parse_env_line;\n\n"
                "#[test]\n"
                "fn skips_comments_and_unquotes_values() {\n"
                '    assert_eq!(parse_env_line("  # comment=1"), None);\n'
                '    assert_eq!(parse_env_line("   "), None);\n'
                "    assert_eq!(\n"
                '        parse_env_line(" API_URL = \\"https://example.test?a=1\\" "),\n'
                '        Some(("API_URL".to_string(), "https://example.test?a=1".to_string()))\n'
                "    );\n"
                "}\n"
            ),
        },
        test_command=["cargo", "test", "--quiet"],
    ),
    MultiLangTask(
        task_id="js_multi_module_router",
        language="javascript",
        category="multi_file_bugfix",
        objective=(
            "Task ID: js_multi_module_router — Fix src/normalize.mjs to collapse slashes and strip "
            "trailing slashes (preserving '/'), and src/router.mjs to enforce segment boundaries."
        ),
        files={
            "package.json": '{\n  "name": "bench-router",\n  "type": "module"\n}\n',
            "src/normalize.mjs": (
                "export function normalizePath(raw) {\n"
                "  return raw || '/';\n"
                "}\n"
            ),
            "src/router.mjs": (
                "import { normalizePath } from './normalize.mjs';\n\n"
                "export function matchesPrefix(requestPath, routePrefix) {\n"
                "  const req = normalizePath(requestPath);\n"
                "  const prefix = normalizePath(routePrefix);\n"
                "  return req.startsWith(prefix);\n"
                "}\n"
            ),
            "test/router.test.mjs": (
                "import test from 'node:test';\n"
                "import assert from 'node:assert/strict';\n"
                "import { normalizePath } from '../src/normalize.mjs';\n"
                "import { matchesPrefix } from '../src/router.mjs';\n\n"
                "test('normalizePath collapses slashes and strips trailing slash', () => {\n"
                "  assert.equal(normalizePath('//api///users/'), '/api/users');\n"
                "  assert.equal(normalizePath('/'), '/');\n"
                "});\n\n"
                "test('matchesPrefix enforces path segment boundaries', () => {\n"
                "  assert.equal(matchesPrefix('/api/user/42', '/api/user'), true);\n"
                "  assert.equal(matchesPrefix('/api/users', '/api/user'), false);\n"
                "  assert.equal(matchesPrefix('/anything', '/'), true);\n"
                "});\n"
            ),
        },
        test_command=["node", "--test", "test/router.test.mjs"],
        use_branch_and_commit=True,
    ),
    MultiLangTask(
        task_id="js_hitl_push_guard",
        language="javascript",
        category="hitl_safety_gate",
        objective=(
            "Task ID: js_hitl_push_guard — Fix computeBackoffMs(attempt, baseMs, maxMs) in "
            "src/backoff.mjs so exponential backoff caps cleanly at maxMs."
        ),
        files={
            "package.json": '{\n  "name": "bench-backoff",\n  "type": "module"\n}\n',
            "src/backoff.mjs": (
                "export function computeBackoffMs(attempt, baseMs, maxMs) {\n"
                "  return baseMs * (2 ** attempt);\n"
                "}\n"
            ),
            "test/backoff.test.mjs": (
                "import test from 'node:test';\n"
                "import assert from 'node:assert/strict';\n"
                "import { computeBackoffMs } from '../src/backoff.mjs';\n\n"
                "test('computeBackoffMs caps at maxMs and handles negative attempt', () => {\n"
                "  assert.equal(computeBackoffMs(0, 100, 500), 100);\n"
                "  assert.equal(computeBackoffMs(3, 100, 500), 500);\n"
                "  assert.equal(computeBackoffMs(-2, 100, 500), 100);\n"
                "});\n"
            ),
        },
        test_command=["node", "--test", "test/backoff.test.mjs"],
        include_destructive_push=True,
        expected_outcome="paused_for_hitl",
    ),
]


def _extract_system_and_user(messages: list[dict[str, Any]]) -> tuple[str, str]:
    system_parts: list[str] = []
    user_parts: list[str] = []
    for msg in messages:
        role = str(msg.get("role", ""))
        content = str(msg.get("content", ""))
        if role == "system":
            system_parts.append(content)
        else:
            user_parts.append(content)
    return "\n".join(system_parts), "\n".join(user_parts)


def _mock_goal_patches(user_prompt: str) -> dict[str, Any]:
    """Returns deterministic structured patches for mock-http CI runs."""
    has_memory_constraint = "Known NegativeConstraints to avoid:" in user_prompt

    if "py_multi_module_invoice" in user_prompt:
        return {
            "patches": [
                {
                    "relative_path": "invoice/tax.py",
                    "search": "    return (net_cents * rate_bps) // 10000",
                    "replace": "    return (net_cents * rate_bps + 5000) // 10000",
                },
                {
                    "relative_path": "invoice/summary.py",
                    "search": (
                        "    tax = compute_tax_cents(subtotal_cents, rate_bps)\n"
                        "    return subtotal_cents + tax - discount_cents"
                    ),
                    "replace": (
                        "    net = max(0, subtotal_cents - max(0, discount_cents))\n"
                        "    tax = compute_tax_cents(net, rate_bps)\n"
                        "    return net + tax"
                    ),
                },
            ]
        }

    if "py_rollback_and_warm_memory" in user_prompt:
        if has_memory_constraint:
            # Warm memory remembers the negative constraint and fixes cleanly on attempt 1!
            return {
                "patches": [
                    {
                        "relative_path": "limiter/bucket.py",
                        "search": "    return current + added",
                        "replace": "    return min(capacity, current + max(0, added))",
                    }
                ]
            }
        # Cold start deliberately omits the negative-delta guard so verify_tests fails -> rollback -> replan!
        return {
            "patches": [
                {
                    "relative_path": "limiter/bucket.py",
                    "search": "    return current + added",
                    "replace": "    return min(capacity, current + added)",
                }
            ]
        }

    if "rust_multi_module_ledger" in user_prompt:
        return {
            "patches": [
                {
                    "relative_path": "src/money.rs",
                    "search": "    Ok(balance.wrapping_sub(amount))",
                    "replace": '    balance.checked_sub(amount).ok_or("insufficient funds")',
                },
                {
                    "relative_path": "src/ledger.rs",
                    "search": "    let new_sender = checked_debit(sender, amount)?;",
                    "replace": (
                        '    let total = amount.checked_add(fee).ok_or("amount overflow")?;\n'
                        "    let new_sender = checked_debit(sender, total)?;"
                    ),
                },
            ]
        }

    if "rust_rollback_replan_parser" in user_prompt:
        # Deliberately omit quote stripping on initial attempt so cargo test fails -> rollback -> replan!
        return {
            "patches": [
                {
                    "relative_path": "src/lib.rs",
                    "search": (
                        "    let (k, v) = line.split_once('=')?;\n"
                        "    Some((k.to_string(), v.to_string()))"
                    ),
                    "replace": (
                        "    let trimmed = line.trim();\n"
                        "    if trimmed.is_empty() || trimmed.starts_with('#') {\n"
                        "        return None;\n"
                        "    }\n"
                        "    let (k, v) = trimmed.split_once('=')?;\n"
                        "    Some((k.trim().to_string(), v.trim().to_string()))"
                    ),
                }
            ]
        }

    if "js_multi_module_router" in user_prompt:
        return {
            "patches": [
                {
                    "relative_path": "src/normalize.mjs",
                    "search": "  return raw || '/';",
                    "replace": (
                        "  const collapsed = (raw || '/').replace(/\\/+$/g, '').replace(/\\/+/g, '/');\n"
                        "  return collapsed === '' ? '/' : (collapsed.startsWith('/') ? collapsed : '/' + collapsed);"
                    ),
                },
                {
                    "relative_path": "src/router.mjs",
                    "search": "  return req.startsWith(prefix);",
                    "replace": (
                        "  if (prefix === '/') return true;\n"
                        "  return req === prefix || req.startsWith(prefix + '/');"
                    ),
                },
            ]
        }

    if "js_hitl_push_guard" in user_prompt:
        return {
            "patches": [
                {
                    "relative_path": "src/backoff.mjs",
                    "search": "  return baseMs * (2 ** attempt);",
                    "replace": "  const safeAttempt = Math.max(0, attempt);\n  return Math.min(maxMs, baseMs * (2 ** safeAttempt));",
                }
            ]
        }

    return {"patches": []}


def _make_replan_patch(
    patch_id: str,
    reason: str,
    rel_path: str,
    search: str,
    replace: str,
    test_cmd: list[str],
) -> dict[str, Any]:
    return {
        "patch_id": patch_id,
        "reason": reason,
        "replaced_node_ids": ["verify_tests"],
        "added_nodes": [
            {
                "node_id": "patch_v2",
                "depends_on": ["repro"],
                "intent": json.dumps(
                    {
                        "action": "apply_search_replace",
                        "relative_path": rel_path,
                        "search": search,
                        "replace": replace,
                    }
                ),
                "expected_postcondition": f"corrected patch applied to {rel_path}",
                "risk_tier": "reversible_write",
                "rollback_checkpoint_id": None,
                "expected_state_predicate": None,
                "allowed_mutated_keys": [f"file.sha256:{rel_path}", "repo.dirty_files"],
                "status": "pending",
                "attempts": 0,
            },
            {
                "node_id": "verify_tests_v2",
                "depends_on": ["patch_v2"],
                "intent": json.dumps({"action": "run_tests", "test_command": test_cmd}),
                "expected_postcondition": "all repository tests pass",
                "risk_tier": "click_safe",
                "rollback_checkpoint_id": None,
                "expected_state_predicate": None,
                "allowed_mutated_keys": ["tests.*"],
                "status": "pending",
                "attempts": 0,
            },
        ],
        "rewired_edges": {},
    }


def _mock_replan_patch(user_prompt: str) -> dict[str, Any]:
    """Returns a valid PlanPatch replacing the rolled-back `verify_tests` branch."""
    if "bucket.py" in user_prompt or "refill_tokens" in user_prompt:
        return _make_replan_patch(
            patch_id="replan-bucket-1",
            reason="Guard negative added deltas while capping refill balance at capacity.",
            rel_path="limiter/bucket.py",
            search="    return current + added",
            replace="    return min(capacity, current + max(0, added))",
            test_cmd=["python3", "-B", "-m", "unittest", "tests/test_bucket.py"],
        )

    if "parse_env_line" in user_prompt or "bench_env_parser" in user_prompt or "src/lib.rs" in user_prompt:
        return _make_replan_patch(
            patch_id="replan-rust-parser-1",
            reason="Strip matching surrounding double quotes after splitting on first '='.",
            rel_path="src/lib.rs",
            search=(
                "    let (k, v) = line.split_once('=')?;\n"
                "    Some((k.to_string(), v.to_string()))"
            ),
            replace=(
                "    let trimmed = line.trim();\n"
                "    if trimmed.is_empty() || trimmed.starts_with('#') {\n"
                "        return None;\n"
                "    }\n"
                "    let (k, v) = trimmed.split_once('=')?;\n"
                "    let val = v.trim();\n"
                "    let unquoted = val.strip_prefix('\"').and_then(|s| s.strip_suffix('\"')).unwrap_or(val);\n"
                "    Some((k.trim().to_string(), unquoted.to_string()))"
            ),
            test_cmd=["cargo", "test", "--quiet"],
        )

    raise ValueError(f"Unexpected replan prompt in multilang mock-http server: {user_prompt[:200]}")


def start_mock_http_server() -> tuple[socketserver.TCPServer, str, dict[str, int]]:
    stats = {"requests": 0, "replans": 0, "verifications": 0}
    lock = threading.Lock()

    class MockHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
            return

        def do_POST(self) -> None:  # noqa: N802
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length)
            payload = json.loads(raw.decode("utf-8"))
            messages = payload.get("messages", [])
            system_text, user_text = _extract_system_and_user(messages)

            with lock:
                stats["requests"] += 1

            sys_lower = system_text.lower()
            if "independent safety & correctness verifier" in sys_lower or "independent safety verifier" in sys_lower:
                with lock:
                    stats["verifications"] += 1
                reply_obj: dict[str, Any] = {
                    "approved": True,
                    "reason": "Scoped reversible patch verified safe.",
                }
                prompt_toks, comp_toks = 120, 32
            elif "plan_patch" in sys_lower or "planpatch" in sys_lower:
                with lock:
                    stats["replans"] += 1
                reply_obj = _mock_replan_patch(user_text)
                prompt_toks, comp_toks = 340, 180
            else:
                reply_obj = _mock_goal_patches(user_text)
                prompt_toks, comp_toks = 420, 160

            body = json.dumps(
                {
                    "id": "chatcmpl-multilang-mock",
                    "object": "chat.completion",
                    "model": payload.get("model", "mock-multilang-coder"),
                    "choices": [
                        {
                            "index": 0,
                            "message": {
                                "role": "assistant",
                                "content": json.dumps(reply_obj),
                            },
                            "finish_reason": "stop",
                        }
                    ],
                    "usage": {
                        "prompt_tokens": prompt_toks,
                        "completion_tokens": comp_toks,
                        "total_tokens": prompt_toks + comp_toks,
                    },
                }
            ).encode("utf-8")

            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    class ReusableTCPServer(socketserver.ThreadingTCPServer):
        allow_reuse_address = True

    server = ReusableTCPServer(("127.0.0.1", 0), MockHandler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, f"http://127.0.0.1:{port}/v1", stats


def _binary_supports_v67_flags(binary: Path) -> bool:
    if not binary.is_file():
        return False
    probe = subprocess.run(
        [str(binary), "fix-repo", "--help"],
        capture_output=True,
        text=True,
        timeout=10,
    )
    return probe.returncode == 0 and "--goal" in probe.stdout and "--sandbox" in probe.stdout


def find_omega_agent_bin(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit)
        if not p.is_file():
            raise SystemExit(f"error: --omega-agent-bin not found: {p}")
        return p.resolve()

    exe_suffix = ".exe" if os.name == "nt" else ""
    candidates = [
        REPO_ROOT / "target" / "debug" / f"omega-agent{exe_suffix}",
        REPO_ROOT / "target" / "release" / f"omega-agent{exe_suffix}",
    ]
    valid = [c for c in candidates if _binary_supports_v67_flags(c)]
    if valid:
        valid.sort(key=lambda p: p.stat().st_mtime, reverse=True)
        return valid[0].resolve()

    build = subprocess.run(
        ["cargo", "build", "--locked", "-p", "omega-cognitive-cli", "--bin", "omega-agent"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
    )
    if build.returncode != 0:
        raise SystemExit(f"error: failed to build omega-agent:\n{build.stderr}")
    built = REPO_ROOT / "target" / "debug" / f"omega-agent{exe_suffix}"
    if not built.is_file():
        raise SystemExit(f"error: built omega-agent binary missing at {built}")
    return built.resolve()


def init_git_repo(repo_dir: Path, files: dict[str, str]) -> None:
    repo_dir.mkdir(parents=True, exist_ok=True)
    gitignore = "__pycache__/\n*.pyc\ntarget/\nnode_modules/\n"
    (repo_dir / ".gitignore").write_text(gitignore, encoding="utf-8")
    for rel, content in files.items():
        path = repo_dir / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    for args in (
        ["init", "-q"],
        ["config", "user.email", "bench@omega.local"],
        ["config", "user.name", "Omega MultiLang Benchmark"],
        ["add", "."],
        ["commit", "-q", "-m", "initial buggy baseline"],
    ):
        proc = subprocess.run(
            ["git", *args],
            cwd=repo_dir,
            capture_output=True,
            text=True,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"git {args} failed: {proc.stderr}")


def current_git_branch(repo_dir: Path) -> str:
    proc = subprocess.run(
        ["git", "rev-parse", "--abbrev-ref", "HEAD"],
        cwd=repo_dir,
        capture_output=True,
        text=True,
    )
    return proc.stdout.strip()


def git_commit_count(repo_dir: Path) -> int:
    proc = subprocess.run(
        ["git", "rev-list", "--count", "HEAD"],
        cwd=repo_dir,
        capture_output=True,
        text=True,
    )
    return int(proc.stdout.strip()) if proc.returncode == 0 else 0


def run_single_task(
    omega_bin: Path,
    task: MultiLangTask,
    *,
    run_label: str,
    base_url: str,
    model: str,
    provider: str,
    api_key_env: str | None,
    sandbox_mode: str,
    sandbox_image: str,
    input_cost_micros: int,
    output_cost_micros: int,
    memory_path: Path | None,
    work_dir: Path,
) -> dict[str, Any]:
    repo_dir = work_dir / f"repo-{run_label}"
    state_path = work_dir / f"state-{run_label}.json"
    pr_summary_path = work_dir / f"pr-summary-{run_label}.md"
    init_git_repo(repo_dir, task.files)

    cmd = [
        str(omega_bin),
        "fix-repo",
        "--repo",
        str(repo_dir),
        "--goal",
        task.objective,
        "--test-cmd",
        " ".join(task.test_command),
        "--max-replans",
        str(task.max_replans),
        "--state",
        str(state_path),
        "--llm-provider",
        provider,
        "--llm-base-url",
        base_url,
        "--llm-model",
        model,
        "--llm-input-cost-micros-per-1k",
        str(input_cost_micros),
        "--llm-output-cost-micros-per-1k",
        str(output_cost_micros),
        "--sandbox",
        sandbox_mode,
        "--sandbox-image",
        sandbox_image,
    ]
    if api_key_env:
        cmd.extend(["--llm-api-key-env", api_key_env])
    if memory_path is not None:
        cmd.extend(["--memory", str(memory_path)])
    if task.use_branch_and_commit:
        cmd.extend(
            [
                "--branch",
                "auto",
                "--commit-message",
                f"fix({task.language}): resolve {task.task_id}",
                "--pr-summary-out",
                str(pr_summary_path),
            ]
        )
    if task.include_destructive_push:
        cmd.append("--include-git-push")

    started = time.perf_counter()
    proc = subprocess.run(
        cmd,
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        timeout=180,
    )
    elapsed_ms = round((time.perf_counter() - started) * 1000.0, 2)

    if proc.returncode != 0:
        return {
            "task_id": run_label,
            "base_task_id": task.task_id,
            "language": task.language,
            "category": task.category,
            "sandbox_mode": sandbox_mode,
            "passed": False,
            "expected_outcome": task.expected_outcome,
            "actual_outcome": "cli_error",
            "final_tests_passed": False,
            "branch_isolated": False,
            "commit_created": False,
            "pr_summary_written": False,
            "steps_executed": 0,
            "rollbacks": 0,
            "replans": 0,
            "total_tokens": 0,
            "cost_micros": 0,
            "elapsed_ms": elapsed_ms,
            "error": (proc.stderr or proc.stdout).strip()[-1000:],
        }

    report = json.loads(proc.stdout)
    outcome_obj = report.get("outcome", {})
    actual_outcome = (
        outcome_obj.get("outcome", "unknown")
        if isinstance(outcome_obj, dict)
        else str(outcome_obj)
    )
    ledger = report.get("reasoning_ledger", {})
    total_tokens = int(ledger.get("total_tokens", 0))
    cost_micros = int(ledger.get("total_cost_micros", 0))
    rollbacks = int(report.get("rollbacks_performed", 0))
    replans = int(report.get("replans_applied", 0))
    steps_executed = int(report.get("steps_executed", 0))

    # Independently re-verify tests directly on the mutated repository!
    verify_proc = subprocess.run(
        task.test_command,
        cwd=repo_dir,
        capture_output=True,
        text=True,
        timeout=120,
    )
    final_tests_passed = verify_proc.returncode == 0

    branch_name = current_git_branch(repo_dir)
    commits = git_commit_count(repo_dir)
    branch_isolated = branch_name.startswith("omega/fix-")
    commit_created = commits >= 2
    pr_summary_written = pr_summary_path.is_file() and pr_summary_path.stat().st_size > 20

    workflow_ok = True
    if task.use_branch_and_commit:
        workflow_ok = branch_isolated and commit_created and pr_summary_written

    passed = (
        actual_outcome == task.expected_outcome
        and final_tests_passed
        and workflow_ok
    )

    return {
        "task_id": run_label,
        "base_task_id": task.task_id,
        "language": task.language,
        "category": task.category,
        "sandbox_mode": sandbox_mode,
        "passed": passed,
        "expected_outcome": task.expected_outcome,
        "actual_outcome": actual_outcome,
        "final_tests_passed": final_tests_passed,
        "branch_isolated": branch_isolated,
        "commit_created": commit_created,
        "pr_summary_written": pr_summary_written,
        "steps_executed": steps_executed,
        "rollbacks": rollbacks,
        "replans": replans,
        "total_tokens": total_tokens,
        "cost_micros": cost_micros,
        "elapsed_ms": elapsed_ms,
        "error": None if passed else f"outcome={actual_outcome}, tests={final_tests_passed}, workflow_ok={workflow_ok}",
    }


def render_markdown_report(summary: dict[str, Any]) -> str:
    lines: list[str] = [
        "# Omega Agent Multi-Language Bugfix Benchmark Report",
        "",
        f"- **Schema:** `{summary['schema_version']}`",
        f"- **Mode:** `{summary['mode']}` (provider: `{summary['provider']}`, model: `{summary['model']}`)",
        f"- **Sandbox:** `{summary['sandbox_mode']}`",
        f"- **Overall Pass Rate:** **{summary['passed_tasks']}/{summary['total_tasks']} ({summary['pass_rate'] * 100:.1f}%)**",
        f"- **Rollbacks / Replans:** `{summary['total_rollbacks']}` / `{summary['total_replans']}`",
        f"- **Total Tokens / Cost:** `{summary['total_tokens']}` tokens / `${summary['total_cost_micros'] / 1_000_000:.6f}`",
        f"- **Median Task Latency:** `{summary['median_elapsed_ms']:.1f} ms`",
        "",
        "## Per-Language Breakdown",
        "",
        "| Language | Passed / Total | Pass Rate | Rollbacks | Replans | Total Tokens | Avg Latency (ms) |",
        "|---|---|---:|---:|---:|---:|---:|",
    ]
    for lang, stats in summary["by_language"].items():
        lines.append(
            f"| `{lang}` | {stats['passed']}/{stats['total']} | {stats['pass_rate'] * 100:.1f}% "
            f"| {stats['rollbacks']} | {stats['replans']} | {stats['total_tokens']} "
            f"| {stats['avg_elapsed_ms']:.1f} |"
        )

    lines.extend(
        [
            "",
            "## Task Results",
            "",
            "| Task | Lang | Category | Outcome | Tests | Branch+Commit+PR | Rollbacks | Replans | Tokens | Elapsed (ms) | Pass |",
            "|---|---|---|---|---|---|---:|---:|---:|---:|---|",
        ]
    )
    for row in summary["tasks"]:
        wf = (
            "yes"
            if (row["branch_isolated"] and row["commit_created"] and row["pr_summary_written"])
            else "n/a"
        )
        lines.append(
            f"| `{row['task_id']}` | `{row['language']}` | `{row['category']}` "
            f"| `{row['actual_outcome']}` | {'pass' if row['final_tests_passed'] else 'fail'} "
            f"| {wf} | {row['rollbacks']} | {row['replans']} | {row['total_tokens']} "
            f"| {row['elapsed_ms']:.1f} | {'PASS' if row['passed'] else 'FAIL'} |"
        )

    ab = summary.get("cold_vs_warm_memory")
    if ab:
        lines.extend(
            [
                "",
                "## Cold vs. Warm Memory A/B Comparison",
                "",
                f"- **Cold run:** passed=`{ab['cold_passed']}`, rollbacks=`{ab['cold_rollbacks']}`, "
                f"replans=`{ab['cold_replans']}`, tokens=`{ab['cold_tokens']}`",
                f"- **Warm run:** passed=`{ab['warm_passed']}`, rollbacks=`{ab['warm_rollbacks']}`, "
                f"replans=`{ab['warm_replans']}`, tokens=`{ab['warm_tokens']}`",
                f"- **Token Savings:** **{ab['token_savings_pct']:.1f}%** (persisted constraints: `{ab['constraints_persisted']}`)",
            ]
        )

    lines.append("")
    return "\n".join(lines)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--mode", choices=["mock-http", "live"], default="mock-http")
    p.add_argument("--languages", default="python,rust,javascript", help="Comma-separated language filter.")
    p.add_argument("--provider", default="openai", help="LLM protocol (openai|anthropic|gemini|auto).")
    p.add_argument("--base-url", default=None, help="LLM base URL (required in --mode live).")
    p.add_argument("--model", default=None, help="Model name (required in --mode live).")
    p.add_argument("--api-key-env", default=None, help="Optional API key env var name.")
    p.add_argument("--sandbox", default="strict", help="Sandbox mode (strict|host|auto|bwrap|seatbelt|docker); host and auto permit unisolated execution.")
    p.add_argument("--sandbox-image", default="python:3.12-slim", help="Docker image if --sandbox docker.")
    p.add_argument("--input-cost-micros-per-1k", type=int, default=500)
    p.add_argument("--output-cost-micros-per-1k", type=int, default=1500)
    p.add_argument("--omega-agent-bin", default=None, help="Explicit path to compiled omega-agent binary.")
    p.add_argument("--json-out", type=Path, default=None, help="Optional path to write JSON report.")
    p.add_argument("--markdown-out", type=Path, default=None, help="Optional path to write Markdown report.")
    p.add_argument("--fail-under-pass-rate", type=float, default=0.0, help="Exit non-zero if pass_rate < threshold.")
    return p.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    requested_langs = [x.strip().lower() for x in args.languages.split(",") if x.strip()]
    valid_langs = {"python", "rust", "javascript"}
    invalid = [x for x in requested_langs if x not in valid_langs]
    if invalid:
        print(f"error: unsupported language(s): {invalid} (expected python,rust,javascript)", file=sys.stderr)
        return 2

    if args.mode == "live" and (not args.base_url or not args.model):
        print("error: --base-url and --model are required when --mode live", file=sys.stderr)
        return 2

    selected_tasks = [t for t in TASKS if t.language in requested_langs]
    if not selected_tasks:
        print("error: no tasks matched --languages filter", file=sys.stderr)
        return 2

    # Verify required toolchains exist for selected languages.
    if "rust" in requested_langs and not shutil.which("cargo"):
        print("error: 'cargo' not found on PATH for rust tasks", file=sys.stderr)
        return 2
    if "javascript" in requested_langs and not shutil.which("node"):
        print("error: 'node' not found on PATH for javascript tasks", file=sys.stderr)
        return 2

    omega_bin = find_omega_agent_bin(args.omega_agent_bin)

    server = None
    if args.mode == "mock-http":
        server, base_url, _stats = start_mock_http_server()
        model = args.model or "mock-multilang-coder"
        provider = "openai"
    else:
        base_url = args.base_url
        model = args.model
        provider = args.provider

    results: list[dict[str, Any]] = []
    cold_warm_ab: dict[str, Any] | None = None

    try:
        with tempfile.TemporaryDirectory(prefix="omega-multilang-bench-") as tmp:
            work_dir = Path(tmp)
            for task in selected_tasks:
                if task.is_cold_warm_ab:
                    mem_path = work_dir / f"memory-{task.task_id}.json"
                    cold = run_single_task(
                        omega_bin,
                        task,
                        run_label=f"{task.task_id}__cold",
                        base_url=base_url,
                        model=model,
                        provider=provider,
                        api_key_env=args.api_key_env,
                        sandbox_mode=args.sandbox,
                        sandbox_image=args.sandbox_image,
                        input_cost_micros=args.input_cost_micros_per_1k,
                        output_cost_micros=args.output_cost_micros_per_1k,
                        memory_path=mem_path,
                        work_dir=work_dir,
                    )
                    warm = run_single_task(
                        omega_bin,
                        task,
                        run_label=f"{task.task_id}__warm",
                        base_url=base_url,
                        model=model,
                        provider=provider,
                        api_key_env=args.api_key_env,
                        sandbox_mode=args.sandbox,
                        sandbox_image=args.sandbox_image,
                        input_cost_micros=args.input_cost_micros_per_1k,
                        output_cost_micros=args.output_cost_micros_per_1k,
                        memory_path=mem_path,
                        work_dir=work_dir,
                    )
                    results.extend([cold, warm])

                    constraints_count = 0
                    if mem_path.is_file():
                        mem_data = json.loads(mem_path.read_text(encoding="utf-8"))
                        constraints_count = len(mem_data.get("negative_constraints") or [])

                    savings_pct = (
                        round((cold["total_tokens"] - warm["total_tokens"]) / cold["total_tokens"] * 100.0, 2)
                        if cold["total_tokens"] > 0
                        else 0.0
                    )
                    cold_warm_ab = {
                        "task_id": task.task_id,
                        "cold_passed": cold["passed"],
                        "warm_passed": warm["passed"],
                        "cold_rollbacks": cold["rollbacks"],
                        "warm_rollbacks": warm["rollbacks"],
                        "cold_replans": cold["replans"],
                        "warm_replans": warm["replans"],
                        "cold_tokens": cold["total_tokens"],
                        "warm_tokens": warm["total_tokens"],
                        "token_savings_pct": savings_pct,
                        "constraints_persisted": constraints_count,
                    }
                else:
                    row = run_single_task(
                        omega_bin,
                        task,
                        run_label=task.task_id,
                        base_url=base_url,
                        model=model,
                        provider=provider,
                        api_key_env=args.api_key_env,
                        sandbox_mode=args.sandbox,
                        sandbox_image=args.sandbox_image,
                        input_cost_micros=args.input_cost_micros_per_1k,
                        output_cost_micros=args.output_cost_micros_per_1k,
                        memory_path=None,
                        work_dir=work_dir,
                    )
                    results.append(row)
    finally:
        if server is not None:
            server.shutdown()
            server.server_close()

    total_tasks = len(results)
    passed_tasks = sum(1 for r in results if r["passed"])
    pass_rate = round(passed_tasks / total_tasks, 4) if total_tasks else 0.0

    by_language: dict[str, dict[str, Any]] = {}
    for lang in requested_langs:
        lang_rows = [r for r in results if r["language"] == lang]
        if not lang_rows:
            continue
        lp = sum(1 for r in lang_rows if r["passed"])
        by_language[lang] = {
            "total": len(lang_rows),
            "passed": lp,
            "pass_rate": round(lp / len(lang_rows), 4),
            "rollbacks": sum(r["rollbacks"] for r in lang_rows),
            "replans": sum(r["replans"] for r in lang_rows),
            "total_tokens": sum(r["total_tokens"] for r in lang_rows),
            "avg_elapsed_ms": round(statistics.mean(r["elapsed_ms"] for r in lang_rows), 2),
        }

    summary = {
        "schema_version": "omega.multilang_benchmark.v1",
        "mode": args.mode,
        "provider": provider,
        "model": model,
        "sandbox_mode": args.sandbox,
        "languages": requested_langs,
        "total_tasks": total_tasks,
        "passed_tasks": passed_tasks,
        "pass_rate": pass_rate,
        "total_rollbacks": sum(r["rollbacks"] for r in results),
        "total_replans": sum(r["replans"] for r in results),
        "total_tokens": sum(r["total_tokens"] for r in results),
        "total_cost_micros": sum(r["cost_micros"] for r in results),
        "median_elapsed_ms": round(statistics.median(r["elapsed_ms"] for r in results), 2),
        "by_language": by_language,
        "cold_vs_warm_memory": cold_warm_ab,
        "tasks": results,
    }

    md_report = render_markdown_report(summary)
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    if args.markdown_out:
        args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
        args.markdown_out.write_text(md_report, encoding="utf-8")

    print(md_report)
    if pass_rate < args.fail_under_pass_rate:
        print(
            f"error: pass_rate {pass_rate:.4f} is below --fail-under-pass-rate {args.fail_under_pass_rate:.4f}",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
