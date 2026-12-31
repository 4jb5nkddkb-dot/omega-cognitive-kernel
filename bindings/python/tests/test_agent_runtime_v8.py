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


def test_agent_runtime_v8_federation_registry_and_policy_hygiene(tmp_path: Path) -> None:
    store = tmp_path / "fleet_fed.json"
    peers_file = tmp_path / "federation_peers.json"

    rt = okp.AgentRuntimeV8(str(store), require_multi_role_audit=True)
    rec = rt.federation_register_peer(
        "peer-primary",
        "https://agent-a.example.com",
        bearer_token_env="OMEGA_PEER_A_TOKEN",
        priority=200,
    )
    assert rec["spec"]["peer_id"] == "peer-primary"
    assert rec["health"] == "unknown"

    rt.federation_register_peer(
        "peer-backup",
        "http://127.0.0.1:18788",
        bearer_token_env="OMEGA_PEER_B_TOKEN",
        priority=100,
    )
    peers = rt.federation_list_peers()
    assert [p["spec"]["peer_id"] for p in peers] == ["peer-primary", "peer-backup"]

    # Raw secret in bearer_token_env fails closed.
    with pytest.raises(RuntimeError, match="bearer_token_env"):
        rt.federation_register_peer(
            "peer-leak",
            "https://leak.example.com",
            bearer_token_env="sk-live-secret-123",
        )

    # Non-loopback plaintext HTTP fails closed.
    with pytest.raises(RuntimeError, match="plaintext http://"):
        rt.federation_register_peer("peer-http", "http://remote.example.com:8787")

    # Save & reload into a fresh AgentRuntimeV8 preserves env-var names cleanly.
    rt.federation_save_peers(str(peers_file))
    rt2 = okp.AgentRuntimeV8(str(tmp_path / "fleet_fed_2.json"))
    assert rt2.federation_load_peers(str(peers_file)) == 2
    assert rt2.federation_remove_peer("peer-backup") is True
    assert len(rt2.federation_list_peers()) == 1

    # Dispatching with zero healthy discovered peers fails closed.
    with pytest.raises(RuntimeError, match="no healthy governance-compliant federated peer"):
        rt2.federation_dispatch("fed-1", "Check repo", skill_id="multi_role_audit")


def test_agent_runtime_v8_tower_snapshot_and_live_loopback_discovery(tmp_path: Path) -> None:
    import http.server
    import json
    import threading

    store = tmp_path / "fleet_tower.json"
    repo = tmp_path / "repo_tower"
    repo.mkdir()

    rt = okp.AgentRuntimeV8(str(store))
    rt.fleet_enqueue("job-xss", str(repo), "<script>alert(1)</script>", ["pytest"])
    summary = rt.tower_summary()
    assert summary["ok"] is True
    assert summary["fleet"]["queued"] == 1

    html = rt.tower_render_html(refresh_secs=10)
    assert '<meta http-equiv="refresh" content="10">' in html
    assert "<script>" not in html
    assert "&lt;script&gt;alert(1)&lt;/script&gt;" in html

    # Spin up a tiny loopback HTTP server serving a valid A2A Agent Card to verify
    # zero-dependency LoopbackFederatedTransport works natively in Python wheels.
    card_payload = {
        "protocolVersion": "0.2.5",
        "name": "Local Python Peer",
        "description": "Governed local peer",
        "url": "http://127.0.0.1:0",
        "version": "8.1.0",
        "provider": {"organization": "Omega", "url": "https://example.com"},
        "capabilities": {
            "streaming": True,
            "pushNotifications": False,
            "stateTransitionHistory": True,
        },
        "authentication": {"schemes": ["Bearer"]},
        "defaultInputModes": ["application/json"],
        "defaultOutputModes": ["application/json"],
        "skills": [
            {
                "id": "multi_role_audit",
                "name": "Audit",
                "description": "Audit skill",
                "tags": ["audit"],
            }
        ],
        "governance": {
            "autonomyLevel": "l2_bounded_reversible",
            "hardSandboxAvailable": True,
            "lifoRollback": True,
            "forbidUnsafeCode": True,
            "mcpProtocolVersion": "2025-03-26",
            "multiRoleAudit": True,
        },
    }

    class CardHandler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            if self.path == "/.well-known/agent.json":
                body = json.dumps(card_payload).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            else:
                self.send_response(404)
                self.end_headers()

        def log_message(self, format: str, *args: object) -> None:
            return

    server = http.server.HTTPServer(("127.0.0.1", 0), CardHandler)
    port = server.server_address[1]
    card_payload["url"] = f"http://127.0.0.1:{port}"
    t = threading.Thread(target=server.serve_forever, daemon=True)
    t.start()
    try:
        rt.federation_register_peer("py-local", f"http://127.0.0.1:{port}")
        discovered = rt.federation_discover_peer("py-local")
        assert discovered["health"] == "healthy"
        assert discovered["card"]["name"] == "Local Python Peer"
    finally:
        server.shutdown()
        server.server_close()
