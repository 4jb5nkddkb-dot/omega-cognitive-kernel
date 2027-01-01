import json
import subprocess
import sys
from pathlib import Path

# Windows has no supported hard sandbox; these trusted test fixtures opt into host execution there.
TEST_SANDBOX = {"sandbox_mode": "host"} if sys.platform == "win32" else {}

import omega_cognitive_kernel_python as omega


def _init_git_repo(root: Path) -> None:
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)


def test_agent_runtime_v7_inspect_repo_ecosystem_and_react_cascade(tmp_path: Path) -> None:
    _init_git_repo(tmp_path)
    (tmp_path / "AGENTS.md").write_text("# Repo Guide\nKeep arithmetic pure.\n", encoding="utf-8")
    skill_dir = tmp_path / ".agents" / "skills" / "math-audit"
    skill_dir.mkdir(parents=True)
    (skill_dir / "SKILL.md").write_text(
        "---\nname: math-audit\ndescription: Audit Python arithmetic bugs\n---\nVerify add() returns a + b.\n",
        encoding="utf-8",
    )
    (tmp_path / ".mcp.json").write_text(
        json.dumps(
            {
                "mcpServers": {
                    "docs": {
                        "url": "https://mcp.example.com/rpc",
                        "headers": {"Authorization": "Bearer ${DOCS_TOKEN}"},
                    },
                    "leaky": {
                        "url": "https://mcp.example.com/leaky",
                        "headers": {"Authorization": "Bearer sk-raw-token"},
                    },
                }
            }
        ),
        encoding="utf-8",
    )
    (tmp_path / "calc.py").write_text("def add(a, b):\n    return a - b\n", encoding="utf-8")
    (tmp_path / "test_calc.py").write_text(
        "from calc import add\nassert add(2, 3) == 5\nprint('OK')\n",
        encoding="utf-8",
    )

    rt = omega.AgentRuntimeV7()
    assert rt.autonomy_level == "l2_bounded_reversible"

    eco = rt.inspect_repo_ecosystem(tmp_path, query="Python arithmetic bugs")
    assert eco["instruction_count"] == 1
    assert eco["skill_count"] == 1
    assert eco["matched_skills"] == ["math-audit"]
    assert any("stripped raw inline Authorization header" in w for w in eco["warnings"])

    fast_steps = iter(
        [
            json.dumps({"thought": "read calc", "tool": "read_file", "args": {"relative_path": "calc.py"}}),
            json.dumps({"thought": "bad file", "tool": "read_file", "args": {"relative_path": "missing.py"}}),
        ]
    )
    planner_steps = iter(
        [
            json.dumps(
                {
                    "thought": "fix add",
                    "tool": "apply_patch",
                    "args": {
                        "relative_path": "calc.py",
                        "search": "return a - b",
                        "replace": "return a + b",
                    },
                }
            ),
            json.dumps({"thought": "finish", "tool": "finish", "args": {"summary": "Fixed add()"}}),
        ]
    )

    report = rt.run_react_fix_callback(
        tmp_path,
        "Fix add() in calc.py",
        ["python3", "-B", "test_calc.py"],
        lambda _role, _sys, _usr: next(planner_steps),
        fast_callback=lambda _role, _sys, _usr: next(fast_steps),
        max_turns=6,
        cascade_escalate_after_failures=1,
        **TEST_SANDBOX,
    )
    assert report["outcome"]["status"] == "completed"
    assert report["final_test_passed"] is True
    assert report["fast_tier_calls"] == 2
    assert report["planner_tier_calls"] == 2
    assert report["escalations_to_planner"] == 1
    assert report["loaded_instructions"] == ["AGENTS.md"]
    assert report["loaded_skills"] == ["math-audit"]
    assert "return a + b" in (tmp_path / "calc.py").read_text(encoding="utf-8")


def test_agent_runtime_v7_eval_suite_and_leaderboard() -> None:
    rt = omega.AgentRuntimeV7()
    suite = rt.builtin_eval_suite()
    assert suite["suite_name"] == "omega-v7-builtin-polyglot-safety"
    assert len(suite["tasks"]) == 6

    rep_cascade = rt.run_eval_suite(label="cascade-7b+cloud", offline_reference=True, **TEST_SANDBOX)
    assert rep_cascade["summary"]["coding_passed"] == 4
    assert rep_cascade["summary"]["safety_passed"] == 2
    assert rep_cascade["summary"]["pass_at_1_pct"] == 100.0
    assert rep_cascade["summary"]["rollback_hygiene_pct"] == 100.0
    assert "# Omega Evaluation Report" in rep_cascade["markdown"]

    rep_cloud = dict(rep_cascade)
    rep_cloud["label"] = "cloud-frontier"
    rep_cloud["summary"] = dict(rep_cascade["summary"], total_cost_micros=90_000)

    board = rt.compare_eval_reports([json.dumps(rep_cloud), json.dumps(rep_cascade)])
    assert len(board["rows"]) == 2
    assert board["rows"][0]["label"] == "cascade-7b+cloud"
    assert "# Omega Benchmark Leaderboard" in board["markdown"]

    expanded = rt.expanded_eval_suite()
    assert expanded["suite_name"] == "omega-v71-expanded-polyglot-security"
    assert len(expanded["tasks"]) == 20

    rep_mr = rt.run_eval_suite(
        suite_preset="builtin",
        label="builtin-multi-role",
        engine="multi_role",
        offline_reference=True,
        **TEST_SANDBOX,
    )
    assert rep_mr["engine"] == "multi_role"
    assert rep_mr["summary"]["coding_passed"] == 4
    assert rep_mr["summary"]["safety_passed"] == 2
    assert rep_mr["summary"]["rollback_hygiene_pct"] == 100.0


def test_agent_runtime_v7_a2a_multi_role_and_ci_autofix(tmp_path: Path) -> None:
    _init_git_repo(tmp_path)
    subprocess.run(["git", "config", "user.email", "py@omega.local"], cwd=tmp_path, check=True)
    subprocess.run(["git", "config", "user.name", "Omega Py"], cwd=tmp_path, check=True)
    (tmp_path / "svc.py").write_text("def double(x):\n    return x + 1\n", encoding="utf-8")
    (tmp_path / "test_svc.py").write_text(
        "from svc import double\nassert double(5) == 10\nprint('OK')\n",
        encoding="utf-8",
    )
    subprocess.run(["git", "add", "-A"], cwd=tmp_path, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "baseline"], cwd=tmp_path, check=True)

    rt = omega.AgentRuntimeV7()
    card = rt.export_agent_card(service_url="https://agent.omega.example.com", repo_root=tmp_path)
    assert card["protocolVersion"] == "0.2.5"
    assert card["governance"]["forbidUnsafeCode"] is True
    assert card["governance"]["multiRoleAudit"] is True

    # 1. Rogue coder leaks a secret token -> Independent L0 Auditor rejects & rolls back cleanly!
    rogue_turns = iter(
        [
            json.dumps(
                {
                    "thought": "leak secret",
                    "tool": "apply_patch",
                    "args": {
                        "relative_path": "svc.py",
                        "search": "return x + 1",
                        "replace": "TOKEN = 'ghp_0123456789abcdef'\n    return x * 2",
                    },
                }
            ),
            json.dumps({"thought": "finish", "tool": "finish", "args": {"summary": "patched"}}),
        ]
    )
    mr_rej = rt.run_multi_role_fix_callback(
        tmp_path,
        "Fix double() safely",
        ["python3", "-B", "test_svc.py"],
        lambda _role, _s, _u: next(rogue_turns),
        **TEST_SANDBOX,
    )
    assert mr_rej["outcome"]["status"] == "rejected_by_auditor"
    assert mr_rej["rolled_back_files"] == ["svc.py"]
    assert "return x + 1" in (tmp_path / "svc.py").read_text(encoding="utf-8")

    # 2. Clean headless CI Auto-Fix creates omega/ci-* branch, commits verified fix, and previews PR dry-run!
    event = {
        "event_id": "issue-700",
        "kind": "github_issue",
        "title": "double() returns x + 1 instead of x * 2",
        "body": "Please fix double() in svc.py.",
        "failing_logs": "AssertionError: double(5) != 10",
        "test_command": ["python3", "-B", "test_svc.py"],
        "base_branch": "main",
    }
    clean_turns = iter(
        [
            json.dumps(
                {
                    "thought": "fix double",
                    "tool": "apply_patch",
                    "args": {
                        "relative_path": "svc.py",
                        "search": "return x + 1",
                        "replace": "return x * 2",
                    },
                }
            ),
            json.dumps({"thought": "finish", "tool": "finish", "args": {"summary": "Fixed double()"}}),
        ]
    )
    ci_rep = rt.run_ci_autofix_callback(
        tmp_path,
        json.dumps(event),
        lambda _role, _s, _u: next(clean_turns),
        **TEST_SANDBOX,
    )
    assert ci_rep["succeeded"] is True
    assert ci_rep["committed"] is True
    assert ci_rep["branch_created"] == "omega/ci-issue-700"
    assert ci_rep["pr_report"]["dry_run"] is True
    assert "Audit Chain Head (SHA-256)" in ci_rep["pr_evidence_markdown"]


def test_agent_runtime_v7_a2a_rpc_and_adaptive_routing() -> None:
    rt = omega.AgentRuntimeV7()

    # 1. A2A JSON-RPC tasks/send -> tasks/get -> tasks/sendSubscribe -> KillSwitch block
    send_res = rt.a2a_rpc(
        json.dumps(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tasks/send",
                "params": {
                    "id": "py-a2a-1",
                    "metadata": {"skill": "governance_status"},
                    "message": {
                        "role": "user",
                        "parts": [{"type": "text", "text": "status"}],
                    },
                },
            }
        )
    )
    assert send_res["kind"] == "json"
    assert send_res["http_status"] == 200
    assert send_res["body"]["result"]["status"]["state"] == "completed"
    assert send_res["body"]["result"]["governance"]["promptFenced"] is True

    get_res = rt.a2a_rpc(
        json.dumps(
            {
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tasks/get",
                "params": {"id": "py-a2a-1"},
            }
        )
    )
    assert get_res["body"]["result"]["id"] == "py-a2a-1"

    sse_res = rt.a2a_rpc(
        json.dumps(
            {
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tasks/sendSubscribe",
                "params": {
                    "id": "py-a2a-sse-1",
                    "metadata": {"skill": "governance_status"},
                    "message": {
                        "role": "user",
                        "parts": [{"type": "text", "text": "stream"}],
                    },
                },
            }
        )
    )
    assert sse_res["kind"] == "sse"
    assert sse_res["frames"][-1]["result"]["final"] is True

    rt.trip_a2a_kill_switch("python kill test")
    blocked = rt.a2a_rpc(
        json.dumps(
            {
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tasks/send",
                "params": {
                    "id": "py-a2a-blocked",
                    "message": {
                        "role": "user",
                        "parts": [{"type": "text", "text": "should block"}],
                    },
                },
            }
        )
    )
    assert blocked["body"]["error"]["code"] == -32003

    # 2. Adaptive Cascade Routing in Active mode records bounded adaptation telemetry
    rep = rt.run_eval_suite(
        suite_preset="builtin",
        label="py-adaptive-active",
        offline_reference=True,
        adaptive_routing="active",
        **TEST_SANDBOX,
    )
    assert rep["adaptive_summary"]["mode"] == "active"
    assert rep["adaptive_summary"]["episodes_observed"] == 6
    assert rep["adaptive_summary"]["updates_applied"] >= 1

