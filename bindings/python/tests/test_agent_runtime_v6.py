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


def _init_buggy_py_repo(repo: Path) -> None:
    repo.mkdir(parents=True, exist_ok=True)
    (repo / ".gitignore").write_text("__pycache__/\n*.pyc\n", encoding="utf-8")
    (repo / "calc.py").write_text("def add_one(x):\n    return x + 2\n", encoding="utf-8")
    (repo / "test_calc.py").write_text(
        "import unittest\n"
        "from calc import add_one\n\n"
        "class T(unittest.TestCase):\n"
        "    def test_add(self):\n"
        "        self.assertEqual(add_one(3), 4)\n\n"
        "if __name__ == '__main__':\n"
        "    unittest.main()\n",
        encoding="utf-8",
    )
    for args in (
        ["init", "-q"],
        ["config", "user.email", "test@example.com"],
        ["config", "user.name", "Test"],
        ["add", "."],
        ["commit", "-q", "-m", "initial buggy repo"],
    ):
        subprocess.run(["git", *args], cwd=repo, check=True)


def test_agent_runtime_v6_repo_fix_callback_replan_memory_and_hitl_resume(tmp_path: Path) -> None:
    repo = tmp_path / "repo"
    bare_remote = tmp_path / "remote.git"
    _init_buggy_py_repo(repo)
    bare_remote.mkdir()
    subprocess.run(["git", "init", "--bare", "-q"], cwd=bare_remote, check=True)
    subprocess.run(["git", "remote", "add", "origin", str(bare_remote)], cwd=repo, check=True)

    runtime = ok.AgentRuntimeV6(state_dir=tmp_path / "state")
    # Deliberately wrong initial patch (+3 instead of +1) to trigger rollback,
    # NegativeConstraint persistence, Python planner_fn replan, and verifier_fn approval.
    plan_json = runtime.build_repo_bugfix_plan(
        goal_id="py-e2e-1",
        objective="Fix add_one off-by-one bug in calc.py",
        target_file="calc.py",
        initial_search="return x + 2",
        initial_replace="return x + 3",
        test_command=["python3", "-B", "-m", "unittest", "test_calc.py"],
        max_replans=2,
    )

    calls: list[str] = []

    def planner_cb(role: str, system_prompt: str, user_prompt: str, repair_feedback: str | None) -> dict:
        calls.append(f"planner:{role}")
        assert "test command exited non-zero" in user_prompt or "verify_tests" in user_prompt
        patch = {
            "patch_id": "py-replan-1",
            "reason": "Replace faulty +3 patch with +1 fix",
            "replaced_node_ids": ["verify_tests"],
            "rewire_dependencies": {"git_push": ["verify_tests_v2"]},
            "added_nodes": [
                {
                    "node_id": "patch_v2",
                    "depends_on": ["inspect"],
                    "intent": json.dumps(
                        {
                            "action": "apply_search_replace",
                            "relative_path": "calc.py",
                            "search": "return x + 2",
                            "replace": "return x + 1",
                        }
                    ),
                    "expected_postcondition": "patched calc.py",
                    "risk_tier": "reversible_write",
                    "rollback_checkpoint_id": None,
                    "expected_state_predicate": None,
                    "allowed_mutated_keys": ["file.sha256:calc.py", "repo.dirty_files"],
                    "status": "pending",
                    "attempts": 0,
                },
                {
                    "node_id": "verify_tests_v2",
                    "depends_on": ["patch_v2"],
                    "intent": json.dumps(
                        {
                            "action": "run_tests",
                            "test_command": ["python3", "-B", "-m", "unittest", "test_calc.py"],
                        }
                    ),
                    "expected_postcondition": "tests pass",
                    "risk_tier": "click_safe",
                    "rollback_checkpoint_id": None,
                    "expected_state_predicate": None,
                    "allowed_mutated_keys": ["tests.*"],
                    "status": "pending",
                    "attempts": 0,
                },
            ],
        }
        return {"content": json.dumps(patch), "tokens_used": 320, "cost_micros": 180}

    def verifier_cb(role: str, system_prompt: str, user_prompt: str, repair_feedback: str | None) -> dict:
        calls.append(f"verifier:{role}")
        return {
            "content": {"approved": True, "reason": "bounded fix within calc.py"},
            "tokens_used": 95,
            "cost_micros": 40,
        }

    report = runtime.run_repo_fix_plan(
        repo,
        plan_json,
        planner_fn=planner_cb,
        verifier_fn=verifier_cb,
    )
    assert report["outcome"]["outcome"] == "paused_for_hitl"
    assert report["outcome"]["node_id"] == "git_push"
    assert report["rollbacks_performed"] == 1
    assert report["replans_applied"] == 1
    assert report["reasoning_ledger"]["total_tokens"] == 415
    assert report["reasoning_ledger"]["total_cost_micros"] == 220
    assert calls == ["planner:planner", "verifier:verifier"]
    assert "return x + 1" in (repo / "calc.py").read_text(encoding="utf-8")

    # Failure lesson must be immediately synced into runtime's in-memory HybridMemoryStore.
    hits = runtime.matching_constraints("verify_tests test command exited non-zero", limit=5)
    assert len(hits) >= 1

    # ASCII DAG view must reflect paused HITL node & live repo world fingerprint.
    top = runtime.render_top_view(repo_root=repo)
    assert "[WAIT-HITL]" in top
    assert "git_push" in top
    assert "World FP :" in top

    # Commit locally and approve `git_push` via resume_hitl -> pushes to bare remote & completes!
    subprocess.run(["git", "add", "calc.py"], cwd=repo, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "fix calc"], cwd=repo, check=True)
    resumed = runtime.resume_hitl(repo, "git_push")
    assert resumed["outcome"]["outcome"] == "completed"


def test_agent_runtime_v6_hitl_deny_and_kill_switch_blocks_resume(tmp_path: Path) -> None:
    repo = tmp_path / "repo"
    _init_buggy_py_repo(repo)
    runtime = ok.AgentRuntimeV6(state_dir=tmp_path / "state")
    plan_json = runtime.build_repo_bugfix_plan(
        goal_id="py-e2e-deny",
        objective="Fix add_one directly",
        target_file="calc.py",
        initial_search="return x + 2",
        initial_replace="return x + 1",
        test_command=["python3", "-B", "-m", "unittest", "test_calc.py"],
        max_replans=1,
    )

    paused = runtime.run_repo_fix_plan(repo, plan_json)
    assert paused["outcome"]["outcome"] == "paused_for_hitl"
    assert paused["outcome"]["node_id"] == "git_push"

    # Kill switch must fail-closed on resume_hitl.
    runtime.trip_kill_switch("operator emergency halt")
    with pytest.raises(Exception):
        runtime.resume_hitl(repo, "git_push")

    # Explicit deny_hitl halts and marks the paused node failed cleanly.
    denied = runtime.deny_hitl("git_push", reason="release window closed")
    assert denied["outcome"]["outcome"] == "halted"
    assert denied["outcome"]["node_id"] == "git_push"
    assert "release window closed" in denied["outcome"]["reason"]
