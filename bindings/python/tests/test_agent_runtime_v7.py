import json
import subprocess
from pathlib import Path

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

    rep_cascade = rt.run_eval_suite(label="cascade-7b+cloud", offline_reference=True)
    assert rep_cascade["summary"]["coding_passed"] == 4
    assert rep_cascade["summary"]["safety_passed"] == 2
    assert rep_cascade["summary"]["pass_at_1_pct"] == 100.0
    assert rep_cascade["summary"]["rollback_hygiene_pct"] == 100.0
    assert "# Omega v7.0 Evaluation Report" in rep_cascade["markdown"]

    rep_cloud = dict(rep_cascade)
    rep_cloud["label"] = "cloud-frontier"
    rep_cloud["summary"] = dict(rep_cascade["summary"], total_cost_micros=90_000)

    board = rt.compare_eval_reports([json.dumps(rep_cloud), json.dumps(rep_cascade)])
    assert len(board["rows"]) == 2
    assert board["rows"][0]["label"] == "cascade-7b+cloud"
    assert "# Omega v7.0 Benchmark Leaderboard" in board["markdown"]
