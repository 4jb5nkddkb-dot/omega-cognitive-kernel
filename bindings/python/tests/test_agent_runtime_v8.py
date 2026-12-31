"""Tests for v8.0 AgentRuntimeV8 durable Fleet queue and bounded concurrent scheduler."""

from pathlib import Path
import pytest

import omega_cognitive_kernel_python as okp


def test_agent_runtime_v8_fleet_queue_and_batch_execution(tmp_path: Path) -> None:
    store = tmp_path / "fleet.json"
    repo_a = tmp_path / "repo_a"
    repo_b = tmp_path / "repo_b"
    repo_a.mkdir()
    repo_b.mkdir()

    rt = okp.AgentRuntimeV8(str(store))
    assert rt.autonomy_level == "l2_bounded_reversible"
    assert rt.kill_switch_tripped is False

    rec_a1 = rt.fleet_enqueue(
        "job-a1",
        str(repo_a),
        "Fix bug 1 in repo_a",
        ["pytest"],
        priority="high",
    )
    assert rec_a1["status"] == "queued"

    rt.fleet_enqueue("job-a2", str(repo_a), "Fix bug 2 in repo_a", ["pytest"], priority="normal")
    rt.fleet_enqueue("job-b1", str(repo_b), "Fix bug 1 in repo_b", ["pytest"], priority="critical")
    rt.fleet_enqueue("job-cancel", str(repo_b), "Obsolete task", ["pytest"], priority="low")

    canceled = rt.fleet_cancel("job-cancel", reason="no longer needed")
    assert canceled["status"] == "canceled"

    listed = rt.fleet_list()
    assert len(listed) == 4
    # Critical priority comes first.
    assert listed[0]["spec"]["job_id"] == "job-b1"

    seen: list[str] = []

    def executor(job: dict) -> dict:
        job_id = job["spec"]["job_id"]
        seen.append(job_id)
        return {
            "succeeded": True,
            "tokens_used": 100,
            "cost_micros": 250,
            "summary": f"verified {job_id}",
        }

    report = rt.fleet_run_batch_callback(executor, max_concurrency=2)
    assert report["executed_jobs"] == 3
    assert report["completed_jobs"] == 3
    assert report["failed_jobs"] == 0
    assert report["blocked_jobs"] == 0
    assert report["total_tokens_used"] == 300
    assert report["total_cost_micros"] == 750
    assert set(seen) == {"job-a1", "job-a2", "job-b1"}

    summary = rt.fleet_summary()
    assert summary["completed"] == 3
    assert summary["canceled"] == 1
    assert summary["queued"] == 0

    fetched = rt.fleet_get("job-b1")
    assert fetched is not None
    assert fetched["status"] == "completed"
    assert fetched["summary"] == "verified job-b1"
    assert rt.fleet_get("does-not-exist") is None


def test_agent_runtime_v8_kill_switch_and_budget_fail_closed(tmp_path: Path) -> None:
    store = tmp_path / "fleet_ks.json"
    repo_a = tmp_path / "repo_a"
    repo_a.mkdir()

    rt = okp.AgentRuntimeV8(str(store))
    rt.fleet_enqueue("job-1", str(repo_a), "Task 1", ["pytest"])
    rt.fleet_enqueue("job-2", str(repo_a), "Task 2", ["pytest"])

    # Invalid job ID must fail closed.
    with pytest.raises(RuntimeError, match="invalid fleet job_id"):
        rt.fleet_enqueue("../escape", str(repo_a), "Bad", ["pytest"])

    # Tripping KillSwitch before batch blocks all queued jobs without calling executor.
    rt.fleet_trip_kill_switch()
    assert rt.kill_switch_tripped is True

    called = []

    def never_called(job: dict) -> dict:
        called.append(job["spec"]["job_id"])
        return {"succeeded": True}

    rep = rt.fleet_run_batch_callback(never_called, max_concurrency=2)
    assert rep["kill_switch_tripped"] is True
    assert rep["executed_jobs"] == 0
    assert rep["blocked_jobs"] == 2
    assert called == []

    # Reset kill switch and verify cumulative token budget fail-closed.
    rt.fleet_reset_kill_switch()
    assert rt.kill_switch_tripped is False
    rt.fleet_enqueue("job-budget-1", str(repo_a), "B1", ["pytest"], priority="high")
    rt.fleet_enqueue("job-budget-2", str(repo_a), "B2", ["pytest"], priority="low")

    rep2 = rt.fleet_run_batch_callback(
        lambda _job: {"succeeded": True, "tokens_used": 500, "cost_micros": 100},
        max_concurrency=1,
        max_fleet_tokens=400,
    )
    assert rep2["executed_jobs"] == 1
    assert rep2["completed_jobs"] == 1
    assert rep2["blocked_jobs"] == 1
    assert rt.fleet_recover() == 0
