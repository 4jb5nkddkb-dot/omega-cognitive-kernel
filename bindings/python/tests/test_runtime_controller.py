import json
from pathlib import Path
import pytest

import omega_cognitive_kernel_python as omega


def test_runtime_controller_inject_event_and_status(tmp_path: Path) -> None:
    ctrl = omega.RuntimeController(tmp_path)
    assert ctrl.state_dir == str(tmp_path)

    ev = ctrl.inject_event("alerts.disk", {"usage_pct": 92}, source="pytest")
    assert ev["topic"] == "alerts.disk"
    assert ev["payload"] == {"usage_pct": 92}
    assert ev["event_id"]
    assert ev["trace_id"]

    inbox = tmp_path / "events_inbox.jsonl"
    assert inbox.exists()
    lines = [line for line in inbox.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert len(lines) == 1
    parsed = json.loads(lines[0])
    assert parsed["topic"] == "alerts.disk"

    # Seed a daemon runtime_status.json and memory file to verify status aggregation.
    (tmp_path / "memory").mkdir(exist_ok=True)
    (tmp_path / "memory" / "entry.md").write_text("# Note\nhello\n", encoding="utf-8")
    (tmp_path / "runtime_status.json").write_text(
        json.dumps({"pid": 1234, "provider": "dry-run-local", "ticks_completed": 5}),
        encoding="utf-8",
    )

    # Without an active daemon.lock, stale runtime_status.json must report online=False.
    st = ctrl.status()
    assert st["online"] is False
    assert st["daemon"]["pid"] == 1234
    assert st["inbox_events"] == 1

    # Advancing events_inbox.offset to the end of events_inbox.jsonl zeroes pending inbox_events.
    (tmp_path / "events_inbox.offset").write_text(
        str(inbox.stat().st_size), encoding="utf-8"
    )
    st_drained = ctrl.status()
    assert st_drained["inbox_events"] == 0
    assert st["memory"]["files"] == 1
    assert st["memory"]["total_bytes"] > 0
    assert st["approvals"]["total"] == 0


def test_runtime_controller_hitl_approvals_roundtrip(tmp_path: Path) -> None:
    ctrl = omega.RuntimeController(tmp_path)
    assert ctrl.list_approvals() == []

    t1 = ctrl.create_approval_ticket(
        "shell",
        "rm_rf",
        arguments={"path": "/tmp/demo"},
        reason="destructive delete",
        ttl_secs=300,
    )
    t2 = ctrl.create_approval_ticket(
        "git",
        "force_push",
        arguments={"branch": "main"},
        reason="destructive push",
        ttl_secs=300,
    )
    assert t1["status"] == "pending"
    assert t2["status"] == "pending"

    pending = ctrl.list_approvals(status="pending")
    assert len(pending) == 2

    approved = ctrl.approve(t1["ticket_id"], actor="pytest-op", note="verified")
    assert approved["status"] == "approved"

    denied = ctrl.deny(t2["ticket_id"], actor="pytest-op", note="too risky")
    assert denied["status"] == "denied"

    st = ctrl.status()
    assert st["approvals"]["pending"] == 0
    assert st["approvals"]["approved"] == 1
    assert st["approvals"]["denied"] == 1
    assert st["approvals"]["total"] == 2


def test_runtime_controller_validation_errors(tmp_path: Path) -> None:
    ctrl = omega.RuntimeController(tmp_path)
    with pytest.raises(ValueError):
        ctrl.inject_event("   ")
    with pytest.raises(ValueError):
        ctrl.list_approvals(status="unknown-status")
