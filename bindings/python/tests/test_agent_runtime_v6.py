"""Pytest coverage for v6.0 AgentRuntimeV6 and v6_contract_manifest."""

from __future__ import annotations

import json
import subprocess
from pathlib import Path

import pytest

import omega_cognitive_kernel_python as ok


def test_v6_contract_manifest_fields() -> None:
    manifest = ok.v6_contract_manifest()
    assert manifest["series"] == "v6"
    assert manifest["default_autonomy_level"] == "l2_bounded_reversible"
    assert manifest["autonomy_contract_version"] >= 1


def test_agent_runtime_v6_autonomy_lease_and_pathlike(tmp_path: Path) -> None:
    runtime = ok.AgentRuntimeV6(state_dir=tmp_path)
    assert runtime.autonomy_level() == "l2_bounded_reversible"

    # Default L2: checkpointed reversible write allowed, uncheckpointed requires HITL, destructive requires HITL.
    assert runtime.evaluate_autonomy("reversible_write", "repo/a.py", True)["decision"] == "allow"
    assert (
        runtime.evaluate_autonomy("reversible_write", "repo/a.py", False)["decision"]
        == "require_hitl"
    )
    assert runtime.evaluate_autonomy("destructive", "repo/a.py", True)["decision"] == "require_hitl"

    # Attach signed L3 lease and verify scoped enforcement.
    secret = b"pytest-v6-lease-secret-0123456789"
    lease = runtime.attach_lease(
        lease_id="lease-py-1",
        max_level="l3_scoped_autonomous",
        allowed_scopes=["repo/src"],
        ttl_secs=600,
        max_steps=16,
        max_cost_micros=500_000,
        signing_secret=secret,
    )
    assert lease["lease_id"] == "lease-py-1"
    assert runtime.autonomy_level() == "l3_scoped_autonomous"
    assert (
        runtime.evaluate_autonomy("reversible_write", "repo/src/mod.py", True)["decision"]
        == "allow"
    )
    assert (
        runtime.evaluate_autonomy("reversible_write", "repo/deploy/prod.yml", True)["decision"]
        == "require_hitl"
    )

    # Kill switch denies everything including reads and blocks subsequent lease attachment.
    runtime.trip_kill_switch("pytest emergency halt")
    assert runtime.evaluate_autonomy("read", "repo/src/mod.py")["decision"] == "deny"
    with pytest.raises(Exception):
        runtime.attach_lease(
            lease_id="lease-py-2",
            max_level="l3_scoped_autonomous",
            allowed_scopes=["repo/src"],
            ttl_secs=600,
            max_steps=16,
            max_cost_micros=500_000,
            signing_secret=secret,
        )


def test_agent_runtime_v6_plan_memory_cjk_tools_audit_and_world(tmp_path: Path) -> None:
    runtime = ok.AgentRuntimeV6(state_dir=tmp_path / "state")

    # PlanGraph validation (DAG + cyclic rejection)
    plan = {
        "goal": {
            "goal_id": "g-py",
            "objective": "fix bug",
            "success_criteria": ["tests pass"],
            "max_steps": 8,
            "max_replans": 2,
            "autonomy_level": "l2_bounded_reversible",
        },
        "nodes": {
            "n1": {
                "node_id": "n1",
                "depends_on": [],
                "intent": "inspect",
                "expected_postcondition": "read",
                "risk_tier": "read",
                "status": "pending",
                "attempts": 0,
            },
            "n2": {
                "node_id": "n2",
                "depends_on": ["n1"],
                "intent": "patch",
                "expected_postcondition": "patched",
                "risk_tier": "reversible_write",
                "status": "pending",
                "attempts": 0,
            },
        },
        "replans_used": 0,
    }
    validated = runtime.validate_plan_json(json.dumps(plan))
    assert validated["valid"] is True
    assert validated["topological_order"] == ["n1", "n2"]
    assert validated["ready_nodes"] == ["n1"]

    # Negative constraints: matching requires overlap > 0 and supports CJK tokenization.
    runtime.record_negative_constraint("repo", "除零错误导致测试崩溃", "修改除法函数前必须检查除数为零")
    cjk_hits = runtime.matching_constraints("修复除法函数的除零错误", limit=5)
    assert len(cjk_hits) == 1
    assert runtime.matching_constraints("completely unrelated query xyz", limit=5) == []

    summary = runtime.consolidate_memory()
    assert summary["active_memories_remaining"] == 0

    # Top-K tool selection
    tools = [
        {
            "tool_id": "git_diff",
            "server": "local",
            "name": "git_diff",
            "description": "Inspect git repository diff and changed source files",
            "tags": ["git", "diff", "repo"],
            "risk_tier": "read",
            "input_schema": {"type": "object"},
        },
        {
            "tool_id": "send_email",
            "server": "local",
            "name": "send_email",
            "description": "Send outbound SMTP email",
            "tags": ["email", "smtp"],
            "risk_tier": "destructive",
            "input_schema": {"type": "object"},
        },
    ]
    selected = runtime.select_top_k_tools(json.dumps(tools), "check git diff in repo", top_k=1)
    assert len(selected) == 1
    assert selected[0]["tool_id"] == "git_diff"

    # Synthesized source static audit
    assert runtime.audit_synthesized_source("def add(a, b):\n    return a + b\n")["safe"] is True
    assert runtime.audit_synthesized_source("import  subprocess\n")["safe"] is False

    # Git repo world inspection via PathLike (releases GIL)
    repo = tmp_path / "repo"
    repo.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.email", "test@example.com"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.name", "Test"], cwd=repo, check=True)
    (repo / "calc.py").write_text("def add(a, b):\n    return a + b\n", encoding="utf-8")
    subprocess.run(["git", "add", "calc.py"], cwd=repo, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=repo, check=True)

    world = runtime.inspect_repo_world(repo, watched_files=["calc.py"])
    assert world["revision"] >= 1
    assert "file.sha256:calc.py" in world["facts"]
