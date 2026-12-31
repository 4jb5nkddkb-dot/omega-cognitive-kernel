"""Tests for AgentRuntimeV9: Semantic LSP Bridge, Cross-Repo Memory Graph, and SHA-256 Fleet Audit."""

import json
from pathlib import Path
import pytest

import omega_cognitive_kernel_python as omega


def test_agent_runtime_v9_lsp_probe_and_static_fallback(tmp_path: Path) -> None:
    repo = tmp_path / "py_demo"
    (repo / ".git").mkdir(parents=True)
    (repo / "pyproject.toml").write_text('[project]\nname = "demo"\n', encoding="utf-8")
    (repo / "math_ops.py").write_text(
        "def compute_tax(amount):\n    return amount * 0.1\n\nclass TaxEngine:\n    pass\n",
        encoding="utf-8",
    )
    (repo / "app.py").write_text(
        "from math_ops import compute_tax\ntotal = compute_tax(100)\n",
        encoding="utf-8",
    )

    rt = omega.AgentRuntimeV9()
    probe = json.loads(rt.lsp_probe(repo))
    assert probe["detected_language"] == "python"
    assert probe["server_program"] is not None

    defs = json.loads(rt.lsp_definition(repo, "app.py", 2, 10))
    assert defs["backend"] in ("lsp_live", "static_fallback")
    assert any(loc["relative_path"] == "math_ops.py" for loc in defs["locations"])

    refs = json.loads(rt.lsp_references(repo, "app.py", 2, 10, True))
    assert len(refs["locations"]) >= 2

    syms = json.loads(rt.lsp_symbols(repo, "math_ops.py"))
    names = {s["name"] for s in syms["symbols"]}
    assert "compute_tax" in names
    assert "TaxEngine" in names


def test_agent_runtime_v9_cross_repo_memory_graph_transfer_and_fencing(tmp_path: Path) -> None:
    graph_path = tmp_path / "memory_graph.json"
    rt = omega.AgentRuntimeV9()

    rec1 = json.loads(
        rt.memory_graph_record(
            graph_path,
            repo_id="billing-svc",
            objective="Fix bps divisor bug",
            succeeded=True,
            summary="Use // 10000 instead of // 1000",
            patterns=["bps_divisor_bug"],
            fix_recipe="Divide basis points by 10000",
            files_touched=["billing/fee.py"],
            tags=["python"],
        )
    )
    assert rec1["cross_repo_transfer_recorded"] is False
    assert rec1["recipe_node_id"] is not None

    recalled = json.loads(
        rt.memory_graph_recall(
            graph_path,
            query="bps_divisor_bug basis points",
            target_repo="checkout-svc",
            top_k=3,
        )
    )
    assert len(recalled["hits"]) >= 1
    assert recalled["hits"][0]["cross_repo"] is True
    assert recalled["hits"][0]["origin_repo"] == "billing-svc"
    assert "<OMEGA_CROSS_REPO_MEMORY_DATA>" in recalled["fenced_prompt"]

    rec2 = json.loads(
        rt.memory_graph_record(
            graph_path,
            repo_id="checkout-svc",
            objective="Apply billing bps fix",
            succeeded=True,
            summary="Applied verified 10000 divisor",
            patterns=["bps_divisor_bug"],
            fix_recipe="Divide basis points by 10000",
        )
    )
    assert rec2["cross_repo_transfer_recorded"] is True

    stats = json.loads(rt.memory_graph_stats(graph_path))
    assert stats["repositories"] == 2
    assert stats["cross_repo_transfers"] == 1

    dot = rt.memory_graph_export_dot(graph_path)
    assert "digraph OmegaCrossRepoMemory" in dot
    assert "transferred_to" in dot


def test_agent_runtime_v9_fleet_audit_chain_and_tamper_detection(tmp_path: Path) -> None:
    ledger = tmp_path / "fleet_audit.json"
    rt = omega.AgentRuntimeV9()

    e1 = json.loads(
        rt.fleet_audit_append(
            ledger,
            kind="job_enqueued",
            actor="python-sdk",
            detail="Enqueued job-9",
            job_id="job-9",
            repo_id="checkout-svc",
        )
    )
    e2 = json.loads(
        rt.fleet_audit_append(
            ledger,
            kind="job_completed",
            actor="worker-1",
            detail="Verified fix",
            job_id="job-9",
            repo_id="checkout-svc",
        )
    )
    assert e1["seq"] == 1
    assert e2["seq"] == 2
    assert e2["prev_hash"] == e1["entry_hash"]

    verified = json.loads(rt.fleet_audit_verify(ledger))
    assert verified["status"] == "ok"
    assert verified["verified_entries"] == 2

    listed = json.loads(rt.fleet_audit_list(ledger, since_seq=1))
    assert len(listed) == 1
    assert listed[0]["seq"] == 2

    # Tampering directly on disk must fail closed with RuntimeError!
    raw = ledger.read_text(encoding="utf-8")
    ledger.write_text(raw.replace("Verified fix", "Tampered fix"), encoding="utf-8")
    with pytest.raises(RuntimeError):
        rt.fleet_audit_verify(ledger)
