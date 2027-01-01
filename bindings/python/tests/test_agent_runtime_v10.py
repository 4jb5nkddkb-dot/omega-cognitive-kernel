"""Tests for AgentRuntimeV10: LSP 3.17 Refactoring, Federated Audit, OTel OTLP/JSON, and Prometheus Metrics."""

import json
import pytest
import omega_cognitive_kernel_python as omega


def test_v10_lsp_hover_diagnostics_workspace_symbols_and_atomic_rename(tmp_path):
    (tmp_path / ".git").mkdir()
    (tmp_path / "pyproject.toml").write_text('[project]\nname = "demo"\n', encoding="utf-8")
    (tmp_path / "pricing.py").write_text(
        "# Calculates net invoice.\ndef legacy_price(x):\n    return x + 5\n",
        encoding="utf-8",
    )
    (tmp_path / "caller.py").write_text(
        "from pricing import legacy_price\nval = legacy_price(10)\n",
        encoding="utf-8",
    )

    rt = omega.AgentRuntimeV10()
    hover = json.loads(rt.lsp_hover(tmp_path, "caller.py", 2, 8))
    assert hover["hover"] is not None
    assert "def legacy_price" in hover["hover"]["contents"]

    ws = json.loads(rt.lsp_workspace_symbols(tmp_path, "legacy_price"))
    assert any(s["name"] == "legacy_price" for s in ws["symbols"])

    dry = json.loads(rt.lsp_rename(tmp_path, "caller.py", 2, 8, "modern_price", True))
    assert dry["dry_run"] is True
    assert dry["edits_applied"] == 3
    assert "legacy_price" in (tmp_path / "pricing.py").read_text(encoding="utf-8")

    applied = json.loads(rt.lsp_rename(tmp_path, "caller.py", 2, 8, "modern_price", False))
    assert applied["dry_run"] is False
    assert applied["edits_applied"] == 3
    assert "def modern_price" in (tmp_path / "pricing.py").read_text(encoding="utf-8")
    assert "val = modern_price(10)" in (tmp_path / "caller.py").read_text(encoding="utf-8")

    (tmp_path / "conflict.py").write_text("<<<<<<< HEAD\nx=1\n=======\nx=2\n>>>>>>> b\n", encoding="utf-8")
    diags = json.loads(rt.lsp_diagnostics(tmp_path, "conflict.py"))
    assert len(diags["diagnostics"]) == 3


def test_v10_federated_audit_ingestion_and_equivocation_rejection(tmp_path):
    rt9 = omega.AgentRuntimeV9()
    rt10 = omega.AgentRuntimeV10()

    ledger_a = tmp_path / "worker_a.json"
    ledger_b = tmp_path / "worker_b.json"
    fed_store = tmp_path / "federated.json"

    rt9.fleet_audit_append(ledger_a, "job_enqueued", "worker-a", "queued job 1", "job-1", "repo-a")
    rt9.fleet_audit_append(ledger_a, "job_completed", "worker-a", "completed job 1", "job-1", "repo-a")
    rt9.fleet_audit_append(ledger_b, "job_completed", "worker-b", "completed job 2", "job-2", "repo-b")

    r1 = json.loads(rt10.federated_audit_ingest(fed_store, "worker-a", "prod-eu", ledger_a))
    assert r1["status"] == "ok"
    assert r1["node_count"] == 1
    assert r1["total_entries"] == 2

    r2 = json.loads(rt10.federated_audit_ingest(fed_store, "worker-b", "prod-eu", ledger_b))
    assert r2["node_count"] == 2
    assert r2["total_entries"] == 3
    assert len(r2["federated_root_sha256"]) == 64

    verified = json.loads(rt10.federated_audit_verify(fed_store))
    assert verified["federated_root_sha256"] == r2["federated_root_sha256"]

    # Equivocation (conflicting rewrite of worker-a seq 1) MUST fail closed.
    forked_a = tmp_path / "worker_a_fork.json"
    rt9.fleet_audit_append(forked_a, "job_enqueued", "worker-a", "TAMPERED", "job-1", "repo-a")
    rt9.fleet_audit_append(forked_a, "job_completed", "worker-a", "completed job 1", "job-1", "repo-a")
    with pytest.raises(Exception, match="equivocation"):
        rt10.federated_audit_ingest(fed_store, "worker-a", "prod-eu", forked_a)


def test_v10_otel_secret_scrubbing_and_prometheus_metrics():
    rt10 = omega.AgentRuntimeV10()
    tp = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
    otlp = json.loads(
        rt10.otel_export_json(
            "omega-control-plane",
            "omega.fleet.dispatch",
            cluster_id="prod-us",
            traceparent=tp,
            duration_ms=42,
            attributes={
                "omega.job_id": "job-42",
                "api_key": "sk-super-secret-value",
                "authorization": "Bearer secret-token",
            },
        )
    )
    span = otlp["resourceSpans"][0]["scopeSpans"][0]["spans"][0]
    assert span["traceId"] == "4bf92f3577b34da6a3ce929d0e0e4736"
    assert span["parentSpanId"] == "00f067aa0ba902b7"
    attr_map = {a["key"]: a["value"]["stringValue"] for a in span["attributes"]}
    assert attr_map["omega.job_id"] == "job-42"
    assert attr_map["api_key"] == "[REDACTED]"
    assert attr_map["authorization"] == "[REDACTED]"

    prom = rt10.prometheus_metrics_snapshot(
        cluster_id='prod"\ninjected_metric 999',
        node_id="cp-1",
        jobs_completed=12,
        nodes_registered=4,
        audit_entries=88,
        security_rejections=3,
    )
    assert 'omega_fleet_jobs_total{cluster="prod\\"\\ninjected_metric 999",status="completed"} 12' in prom
    assert "\ninjected_metric 999\n" not in prom
