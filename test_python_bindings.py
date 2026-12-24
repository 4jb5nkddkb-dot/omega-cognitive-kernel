"""Integration tests for the installed omega-cognitive-kernel Python wheel."""

import json
import math
from importlib.metadata import distribution
from pathlib import Path

import pytest

import omega_cognitive_kernel_python as ok


@pytest.fixture
def state_path(tmp_path):
    return tmp_path / "state.json"


@pytest.fixture
def kernel(state_path):
    return ok.Kernel.with_state_path(str(state_path))


def test_initialization_and_persistence(state_path):
    kernel = ok.Kernel.with_state_path(str(state_path))
    assert Path(kernel.state_path()) == state_path
    assert kernel.status().total_steps == 0
    assert kernel.status().self_modify_enabled is False

    kernel.run("persist this state", 2)
    kernel.save()
    assert state_path.is_file()

    reopened = ok.Kernel.open(str(state_path))
    assert reopened.status().total_steps == 2
    assert Path(reopened.status().state_path) == state_path


def test_from_config_path_loads_toml(tmp_path):
    state_path = tmp_path / "configured-state.json"
    config_path = tmp_path / "kernel.toml"
    config_path.write_text(
        f"state_path = {json.dumps(str(state_path))}\nautosave = false\n",
        encoding="utf-8",
    )

    configured = ok.Kernel.from_config_path(str(config_path))
    assert Path(configured.state_path()) == state_path
    assert configured.status().total_steps == 0


def test_single_step_and_run(kernel):
    step = kernel.step("test goal")
    assert step.steps == 1
    assert step.patches_accepted == 0
    assert len(step.last_actions) == 1
    assert step.last_actions[0] in {"noop", "observe", "explore", "exploit", "stabilize"}
    assert math.isfinite(step.final_avg_err)

    report = kernel.run("another goal", 3)
    assert report.steps == 3
    assert report.patches_accepted == 0
    assert len(report.last_actions) == 3
    assert kernel.status().total_steps == 4


def test_single_step_error_change_matches_before_and_after_state(kernel):
    observed = set()
    for index in range(64):
        before = kernel.status().avg_prediction_error
        report = kernel.step(f"varying prediction input {index}")
        after = kernel.status().avg_prediction_error
        assert report.early_avg_err == pytest.approx(before)
        assert report.final_avg_err == pytest.approx(after)
        assert report.error_decreased is (after < before)
        observed.add(report.error_decreased)
    assert observed == {False, True}


def test_checkpoints_and_rollback(kernel):
    kernel.run("initial goal", 5)
    checkpoint = kernel.create_checkpoint("before_changes")
    assert checkpoint.label == "before_changes"
    assert checkpoint.step == 5

    kernel.run("more goals", 3)
    assert kernel.status().total_steps == 8
    checkpoints = kernel.list_checkpoints()
    assert [item.id for item in checkpoints] == [checkpoint.id]

    kernel.rollback(checkpoint.id)
    assert kernel.status().total_steps == 5

    reopened = ok.Kernel.open(kernel.state_path())
    assert reopened.status().total_steps == 5


def test_snapshot_json_round_trip(kernel, state_path):
    kernel.run("snapshot goal", 2)
    snapshot = kernel.snapshot_json()
    payload = json.loads(snapshot)
    assert payload["total_steps"] == 2
    assert payload["version"] >= 1

    restored = ok.Kernel.with_state_path(str(state_path.with_name("restored.json")))
    restored.apply_snapshot_json(snapshot)
    assert restored.status().total_steps == kernel.status().total_steps
    assert restored.status().avg_prediction_error == pytest.approx(
        kernel.status().avg_prediction_error
    )
    assert restored.status().l2_gate_state == kernel.status().l2_gate_state
    assert restored.status().l2_applied_policy == kernel.status().l2_applied_policy
    assert restored.status().l2_pending_policy == kernel.status().l2_pending_policy
    assert restored.status().l2_alpha == pytest.approx(kernel.status().l2_alpha)
    assert restored.status().l2_beta == pytest.approx(kernel.status().l2_beta)

    with pytest.raises(ValueError, match="expected ident"):
        restored.apply_snapshot_json("not valid JSON")


def test_strategy_weight(kernel):
    report = kernel.run("create strategies", 1)
    strategy = report.last_actions[0]
    assert kernel.set_strategy_weight(strategy, 2.0) is True
    assert kernel.set_strategy_weight("unknown_strategy", 1.0) is False
    kernel.save()

    snapshot = json.loads(ok.Kernel.open(kernel.state_path()).snapshot_json())
    assert snapshot["strategies"][strategy]["weight"] == pytest.approx(2.0)


def test_l2_settings(kernel):
    # L2 is enabled by default.
    assert kernel.status().l2_enabled is True
    kernel.set_l2_enabled(True)
    assert kernel.status().l2_enabled is True
    kernel.set_l2_enabled(False)
    assert kernel.status().l2_enabled is False


def test_audit_size_limit_is_configurable_and_fails_closed(kernel, state_path):
    kernel.set_audit_max_bytes(0)

    with pytest.raises(Exception, match="audit log size limit exceeded"):
        kernel.step("this step cannot be audited")

    assert not (state_path.parent / "audit.jsonl").exists()


def test_trajectory_replay(kernel):
    kernel.set_dump_trajectory(True)
    kernel.run("replay test", 4)

    replay = kernel.replay_trajectory(3)
    assert Path(replay.path) == Path(kernel.state_path()).parent / "trajectory.jsonl"
    assert replay.rows == 4
    assert replay.patches == 0
    assert len(replay.tail) == 3
    assert [row.step for row in replay.tail] == [2, 3, 4]
    assert all(row.goal == "replay test" for row in replay.tail)
    assert sum(count for _, count in replay.action_counts) == 4
    status = kernel.status()
    assert status.l2_gate_state is not None
    assert status.l2_applied_policy is not None
    assert status.l2_pending_policy is not None
    last = replay.tail[-1]
    assert last.l2_gate_state is not None
    assert last.l2_applied_policy is not None
    assert last.l2_pending_policy is not None
    assert last.l2_alpha == pytest.approx(status.l2_alpha)
    assert last.l2_beta == pytest.approx(status.l2_beta)
    assert last.l2_expert_weights.keys() == status.l2_expert_weights.keys()
    for expert, weight in status.l2_expert_weights.items():
        assert last.l2_expert_weights[expert] == pytest.approx(weight)


def test_trajectory_size_limit_setting(kernel):
    assert kernel.trajectory_max_bytes() == 64 * 1024 * 1024
    kernel.set_trajectory_max_bytes(4096)
    assert kernel.trajectory_max_bytes() == 4096


def test_trajectory_size_limit_fails_step_without_appending(kernel):
    kernel.set_trajectory_max_bytes(0)
    with pytest.raises(RuntimeError, match="trajectory size limit exceeded"):
        kernel.step("reject trajectory append")

    trajectory_path = Path(kernel.state_path()).parent / "trajectory.jsonl"
    assert not trajectory_path.exists()


def test_audit_log_tracks_steps_and_rollback(kernel):
    kernel.run("audit goal", 2)
    checkpoint = kernel.create_checkpoint("audit checkpoint")
    kernel.rollback(checkpoint.id)

    log = ok.AuditLog.beside_state(kernel.state_path())
    summary = log.summarize()
    assert summary.steps == 2
    assert summary.checkpoints == 1
    assert summary.rollbacks == 1
    assert len(log.tail(2)) == 2
    assert log.byte_len() > 0


def test_schema_version_is_current(kernel):
    kernel.run("schema goal", 1)
    kernel.save()
    payload = json.loads(ok.Kernel.open(kernel.state_path()).snapshot_json())
    # Schema v6 adds a per-instance case-replay cursor to the v5 safety state.
    assert payload["version"] == 7
    assert payload["case_sample_counter"] >= 0
    assert payload["self_modify_enabled"] is False
    assert "steps_since_last_patch" in payload
    assert "l2_rollback_effect" in payload
    assert "l2_controller" in payload
    assert "l2_pending_policy" in payload
    assert "l2_applied_policy" in payload
    assert "bandit_config" in payload


def test_audit_log_reports_corrupt_records(state_path):
    log = ok.AuditLog.beside_state(str(state_path))
    audit_path = state_path.parent / "audit.jsonl"
    audit_path.write_text("{not-json}\n", encoding="utf-8")

    with pytest.raises(ValueError, match="malformed audit record.*line 1"):
        log.read_all()
    with pytest.raises(ValueError, match="malformed audit record.*line 1"):
        log.poll_after(0)
    with pytest.raises(ValueError, match="malformed audit record.*line 1"):
        log.summarize()


def test_audit_log_reads_external_event_variants_without_panicking(state_path):
    events = [
        {
            "kind": "external_step",
            "step_id": 11,
            "prediction_error": 0.25,
            "observed_risk": 0.4,
            "l1_gate": "active",
            "keep_steady": False,
            "patch_id": "patch-11",
        },
        {
            "kind": "external_rollback",
            "step_id": 12,
            "checkpoint_id": "checkpoint-12",
            "consecutive_rollbacks": 2,
            "next_cooldown": 8,
        },
        {"kind": "external_step_duplicate", "step_id": 13, "last_step_id": 12},
    ]
    audit_path = state_path.parent / "audit.jsonl"
    audit_path.write_text(
        "".join(
            json.dumps({"ts": f"2026-01-01T00:00:0{index}Z", "event": event}) + "\n"
            for index, event in enumerate(events)
        ),
        encoding="utf-8",
    )

    records = ok.AuditLog.beside_state(str(state_path)).read_all()

    assert len(records) == 3
    assert type(records[0].event).__name__ == "ExternalStep"
    assert records[0].event.step_id == 11
    assert records[0].event.prediction_error == pytest.approx(0.25)
    assert records[0].event.observed_risk == pytest.approx(0.4)
    assert records[0].event.l1_gate == "active"
    assert records[0].event.keep_steady is False
    assert records[0].event.patch_id == "patch-11"
    assert type(records[1].event).__name__ == "ExternalRollback"
    assert records[1].event.step_id == 12
    assert records[1].event.checkpoint_id == "checkpoint-12"
    assert records[1].event.consecutive_rollbacks == 2
    assert records[1].event.next_cooldown == 8
    assert type(records[2].event).__name__ == "ExternalStepDuplicate"
    assert records[2].event.step_id == 13
    assert records[2].event.last_step_id == 12


def test_checkpoint_store_skips_corrupt_metadata(state_path):
    checkpoint_dir = state_path.parent / "checkpoints"
    checkpoint_dir.mkdir()
    (checkpoint_dir / "broken.meta.json").write_text("{not-json}", encoding="utf-8")
    store = ok.CheckpointStore.beside_state(str(state_path))
    assert store.list() == []


def test_self_modify_flag_survives_restart(state_path):
    # Enable L1 self-modify via the snapshot, persist, restart, and confirm the
    # switch is still on rather than reverting to the safe default-off.
    kernel = ok.Kernel.with_state_path(str(state_path))
    payload = json.loads(kernel.snapshot_json())
    payload["self_modify_enabled"] = True
    kernel.apply_snapshot_json(json.dumps(payload))
    assert kernel.status().self_modify_enabled is True
    kernel.save()

    reopened = ok.Kernel.open(str(state_path))
    assert reopened.status().self_modify_enabled is True


def test_metrics_snapshot_maps_core_fields_and_is_read_only(kernel):
    metrics = kernel.metrics_snapshot()
    assert isinstance(metrics, ok.KernelMetricsSnapshot)
    assert metrics.steps_total == 0

    kernel.run("metrics snapshot", 2)
    metrics = kernel.metrics_snapshot()
    status = kernel.status()
    expected_fields = {
        "steps_total",
        "cases_in_memory",
        "case_memory_capacity",
        "strategies_in_memory",
        "active_modules",
        "retained_patch_history",
        "average_prediction_error",
        "adaptation_score",
        "error_damping",
        "explore_bonus",
        "risk_tolerance",
        "max_risk",
        "self_modify_enabled",
        "l2_enabled",
        "l2_in_fixed_point",
        "l2_defensive_mode",
        "l2_gate_state",
        "l2_dwell_steps",
        "l2_alignment_score",
        "l2_alpha",
        "l2_beta",
        "l2_lyapunov_potential",
        "l2_dayan_residual",
        "l2_lyapunov_veto",
        "l2_meta_cache_hit",
        "l2_meta_cache_entries",
        "l2_commit_cooldown_remaining",
        "l2_negative_consequence_streak",
        "l2_last_consequence_score",
    }
    assert all(hasattr(metrics, field) for field in expected_fields)
    assert metrics.steps_total == status.total_steps == 2
    assert metrics.cases_in_memory == status.case_count
    assert metrics.strategies_in_memory == status.strategy_count
    assert metrics.active_modules == status.active_modules
    assert metrics.average_prediction_error == pytest.approx(
        status.avg_prediction_error
    )
    assert metrics.l2_gate_state in {"DORMANT", "ACTIVE"}
    assert isinstance(metrics.l2_negative_consequence_streak, int)
    with pytest.raises(AttributeError):
        metrics.steps_total = 99


def test_kernel_context_manager_saves_on_exit_and_can_be_reused(state_path):
    kernel = ok.Kernel.with_state_path(str(state_path))
    kernel.set_autosave(False)

    with kernel as entered:
        assert entered is kernel
        entered.step("context-managed kernel")
        assert not state_path.exists()

    assert state_path.is_file()
    assert ok.Kernel.open(str(state_path)).status().total_steps == 1

    with kernel as entered:
        assert entered is kernel

    assert ok.Kernel.open(str(state_path)).status().total_steps == 1


def test_kernel_context_manager_saves_before_reraising_block_error(state_path):
    kernel = ok.Kernel.with_state_path(str(state_path))
    kernel.set_autosave(False)

    with pytest.raises(RuntimeError, match="managed block failed"):
        with kernel as entered:
            entered.step("exceptional context exit")
            assert not state_path.exists()
            raise RuntimeError("managed block failed")

    assert state_path.is_file()
    assert ok.Kernel.open(str(state_path)).status().total_steps == 1


def test_kernel_context_manager_propagates_save_failures(state_path):
    failed_save_path = state_path.parent / "kernel-failed-save"
    kernel = ok.Kernel.with_state_path(str(failed_save_path))

    with pytest.raises(ValueError):
        with kernel:
            failed_save_path.mkdir()

    chained_path = state_path.parent / "kernel-failed-save-with-body-error"
    kernel = ok.Kernel.with_state_path(str(chained_path))
    with pytest.raises(ValueError) as save_error:
        with kernel:
            chained_path.mkdir()
            raise RuntimeError("managed block failed")

    assert isinstance(save_error.value.__context__, RuntimeError)
    assert str(save_error.value.__context__) == "managed block failed"


def test_closed_loop_session_context_manager_saves_on_exit(state_path):
    session = ok.ClosedLoopSession.from_preset("deterministic", str(state_path))

    with session as entered:
        assert entered is session
        directive = json.loads(entered.step_internal_json())
        assert directive["step_id"] == 1

    assert state_path.is_file()
    assert ok.Kernel.open(str(state_path)).status().total_steps == 1


def test_closed_loop_session_context_manager_saves_before_reraising_block_error(
    state_path,
):
    with pytest.raises(RuntimeError, match="managed block failed"):
        with ok.ClosedLoopSession.from_preset(
            "deterministic", str(state_path)
        ) as session:
            directive = json.loads(session.step_internal_json())
            assert directive["step_id"] == 1
            # Internal steps do not persist this state; __exit__ must create it.
            assert not state_path.exists()
            raise RuntimeError("managed block failed")

    assert state_path.is_file()
    reopened = ok.Kernel.open(str(state_path))
    assert reopened.status().total_steps == 1


def test_closed_loop_session_context_manager_propagates_save_failures(state_path):
    failed_save_path = state_path.parent / "failed-save-state"
    session = ok.ClosedLoopSession.from_preset("deterministic", str(failed_save_path))

    with pytest.raises(ValueError):
        with session:
            failed_save_path.mkdir()

    failed_save_with_body_error = state_path.parent / "failed-save-with-body-error"
    session = ok.ClosedLoopSession.from_preset(
        "deterministic", str(failed_save_with_body_error)
    )
    with pytest.raises(ValueError) as save_error:
        with session:
            failed_save_with_body_error.mkdir()
            raise RuntimeError("managed block failed")

    assert isinstance(save_error.value.__context__, RuntimeError)
    assert str(save_error.value.__context__) == "managed block failed"


def test_closed_loop_session_presets_and_external_loop(state_path):
    expected = {
        "deterministic": {"l0": True, "l1": False, "l2": False},
        "hot_patcher": {"l0": False, "l1": True, "l2": False},
        "meta_guard": {"l0": False, "l1": False, "l2": True},
        "fast_adapt": {"l0": True, "l1": True, "l2": False},
        "steady_prior": {"l0": True, "l1": False, "l2": True},
        "control_plane": {"l0": False, "l1": True, "l2": True},
        "full_kernel": {"l0": True, "l1": True, "l2": True},
    }
    for preset, switches in expected.items():
        session = ok.ClosedLoopSession.from_preset(preset, str(state_path))
        assert json.loads(session.switches_json()) == switches

    with pytest.raises(ValueError, match="unknown loop preset"):
        ok.ClosedLoopSession.from_preset("nonexistent_mode", str(state_path))

    det = ok.ClosedLoopSession.from_preset("deterministic", str(state_path))
    d_int = json.loads(det.step_internal_json())
    assert d_int["l1_gate"] == "disabled"
    assert d_int["keep_steady"] is True

    cp = ok.ClosedLoopSession.from_preset("control_plane", str(state_path))
    blocked = json.loads(cp.step_external_json(1, 0.05, 0.10))
    assert blocked["l1_gate"] == "blocked_by_l2"
    assert blocked["rule_patch"] is None
    assert len(blocked["l2_prior"]["kl_prior_bias"]) > 0
    assert "lyapunov_potential" in blocked["l2_prior"]
    assert "selected_expert" in blocked["l2_prior"]
    active = json.loads(cp.step_external_json(2, 0.60, 0.20))
    assert active["l1_gate"] == "active"
    assert active["rule_patch"] is not None

    rolled = json.loads(cp.step_external_json(3, 0.65, 0.20, None, "degraded"))
    assert rolled["rollback_to_checkpoint"] == "ckpt-2"
    assert active.get("checkpoint_uuid") is not None
    assert rolled.get("rollback_checkpoint_uuid") == active["checkpoint_uuid"]
    assert len(ok.CheckpointStore.beside_state(str(state_path)).list()) >= 1


def test_in_memory_kernel_and_persistence_settings():
    kernel = ok.Kernel.in_memory()

    assert kernel.has_custom_state_store() is True
    assert kernel.audit_max_bytes() == 64 * 1024 * 1024
    assert kernel.redact_user_content() is False

    kernel.set_audit_max_bytes(8192)
    kernel.set_redact_user_content(True)
    assert kernel.audit_max_bytes() == 8192
    assert kernel.redact_user_content() is True
    kernel.save()

    file_backed = ok.Kernel.with_state_path("unused-state.json")
    assert file_backed.has_custom_state_store() is False


def test_pep561_typing_files_and_classifier_are_in_wheel():
    package = distribution("omega-cognitive-kernel")
    files = package.files or []
    file_paths = {path.as_posix() for path in files}

    assert "omega_cognitive_kernel_python/__init__.pyi" in file_paths
    assert "omega_cognitive_kernel_python/py.typed" in file_paths
    assert "Typing :: Typed" in (package.metadata.get_all("Classifier") or [])


def test_closed_loop_session_policy_schema_and_rollback(state_path):
    bad_schema = {
        "params": [
            {
                "name": "bad",
                "min": 1.0,
                "max": 0.5,
                "initial": 0.7,
                "max_step": 0.1,
                "direction": "decrease_on_error",
            }
        ]
    }
    with pytest.raises(ValueError, match="invalid policy schema"):
        ok.ClosedLoopSession.from_preset(
            "control_plane",
            str(state_path),
            policy_schema_json=json.dumps(bad_schema),
        )

    schema = {
        "params": [
            {
                "name": "temperature",
                "min": 0.1,
                "max": 0.9,
                "initial": 0.7,
                "max_step": 0.2,
                "direction": "decrease_on_error",
            },
            {
                "name": "retry_backoff_ms",
                "min": 200.0,
                "max": 5000.0,
                "initial": 500.0,
                "max_step": 800.0,
                "direction": "increase_on_error",
            },
        ]
    }
    schema_json = json.dumps(schema)

    session = ok.ClosedLoopSession.from_preset(
        "control_plane",
        str(state_path),
        policy_schema_json=schema_json,
    )
    d1 = json.loads(session.step_external_json(1, 0.75, 0.20))
    assert len(d1["rule_patch"]["param_updates"]) == 2
    assert 0.1 <= d1["active_params"]["temperature"] < 0.7
    assert 500.0 < d1["active_params"]["retry_backoff_ms"] <= 5000.0

    reopened = ok.ClosedLoopSession.from_preset(
        "control_plane",
        str(state_path),
        policy_schema_json=schema_json,
    )
    rolled = json.loads(reopened.step_external_json(2, 0.80, 0.20, None, "degraded"))
    assert abs(rolled["active_params"]["temperature"] - 0.7) < 1e-9
    assert abs(rolled["active_params"]["retry_backoff_ms"] - 500.0) < 1e-9
    assert len(ok.CheckpointStore.beside_state(str(state_path)).list()) >= 1

def test_adaptive_session_active_lifecycle_and_recovery(state_path):
    baseline = {"temperature": 0.25, "max_concurrency": 4.0}
    candidate = {"temperature": 0.20, "max_concurrency": 3.0}

    with ok.AdaptiveSession.open_active(baseline, state_path=state_path) as session:
        assert session.active_permission_granted() is True
        assert session.schema_version() == 7

        resp = json.loads(
            session.propose(
                "req-py-1",
                "prop-py-1",
                "digest-py-1",
                "active",
                candidate,
            )
        )
        assert resp["decision"] == "active_proposal"
        assert resp["candidate_snapshot"]["version"] == 1

        # Partial application fails closed with ValueError.
        with pytest.raises(ValueError, match="PolicySnapshotMismatch"):
            session.acknowledge_applied(
                "prop-py-1",
                "exec-py-1",
                {"temperature": 0.20, "max_concurrency": 4.0},
            )

        confirmed = json.loads(
            session.acknowledge_applied("prop-py-1", "exec-py-1", candidate)
        )
        assert confirmed["version"] == 1
        assert confirmed["params"] == candidate

        fb = json.loads(
            session.feedback_completed("fb-py-1", "prop-py-1", "exec-py-1", 0.5, -0.05, 0.0)
        )
        assert fb["state"] == "settled"
        assert fb["learning_applied"] is True

    # Reopen from disk and verify confirmed policy + monotonic recovery advice.
    reopened = ok.AdaptiveSession.open_active(baseline, state_path=state_path)
    confirmed_after = json.loads(reopened.confirmed_policy_json())
    assert confirmed_after["version"] == 1
    rec = json.loads(reopened.recommend_recovery(baseline))
    assert rec["next_candidate_version"] == 2
    assert rec["recovery_params"] == baseline


def test_adaptive_guard_shadow_never_mutates_params():
    baseline = {"max_concurrency": 4.0, "retry_backoff_ms": 40.0}
    candidate = {"max_concurrency": 2.0, "retry_backoff_ms": 65.0}

    with ok.AdaptiveGuard.shadow(baseline) as guard:
        assert guard.params() == baseline
        step = guard.propose_and_apply(candidate)
        assert step["decision"] == "shadow_proposal"
        assert step["applied"] is False
        assert step["params"] == baseline
        assert guard.params() == baseline

        stats = guard.stats()
        assert stats["mode"] == "shadow"
        assert stats["active_permission_granted"] is False
        assert stats["proposals_emitted"] == 1
        assert stats["proposals_applied"] == 0
        assert stats["proposals_settled"] == 0

        with pytest.raises(ValueError, match="no applied execution"):
            guard.record_outcome(step["proposal_id"], reward=0.5)


def test_adaptive_guard_active_lifecycle_persistence_and_recovery(state_path):
    baseline = {"max_concurrency": 4.0, "retry_backoff_ms": 40.0}
    candidate = {"max_concurrency": 2.0, "retry_backoff_ms": 65.0}

    with ok.AdaptiveGuard.active(baseline, state_path=str(state_path)) as guard:
        step = guard.propose_and_apply(candidate)
        assert step["decision"] == "active_proposal"
        assert step["applied"] is True
        assert step["params"] == candidate
        assert guard.params() == candidate
        assert step["confirmed_policy"]["version"] == 1

        fb = guard.record_outcome(step["proposal_id"], reward=0.75, error_delta=0.05)
        assert fb["state"] == "settled"
        assert fb["learning_applied"] is True

        stats = guard.stats()
        assert stats["mode"] == "active"
        assert stats["proposals_emitted"] == 1
        assert stats["proposals_applied"] == 1
        assert stats["proposals_settled"] == 1

    # Reopen from disk: confirmed params persist and recovery targets baseline at version 2.
    reopened = ok.AdaptiveGuard.active(baseline, state_path=str(state_path))
    assert reopened.params() == candidate
    rec = reopened.recommend_recovery()
    assert rec["next_candidate_version"] == 2
    assert rec["recovery_params"] == baseline


def test_adaptive_guard_keep_and_unknown_outcome():
    baseline = {"max_concurrency": 4.0}
    with ok.AdaptiveGuard.keep(baseline) as keep_guard:
        res = keep_guard.propose_and_apply({"max_concurrency": 2.0})
        assert res["decision"] == "keep"
        assert res["applied"] is False
        assert keep_guard.params() == baseline

    with ok.AdaptiveGuard.active(baseline) as active_guard:
        step = active_guard.propose_and_apply({"max_concurrency": 2.0})
        unknown = active_guard.record_unknown(step["proposal_id"])
        assert unknown["state"] == "reconciliation_required"


def test_adaptive_guard_persists_sequence_across_restarts(state_path):
    baseline = {"max_concurrency": 4.0}
    with ok.AdaptiveGuard.active(baseline, state_path=str(state_path)) as g1:
        s1 = g1.propose_and_apply({"max_concurrency": 2.0})
        assert s1["applied"] is True
        g1.record_outcome(s1["proposal_id"], reward=0.8)

    # Reopening from disk must advance sequence IDs cleanly without colliding with guard-prop-1.
    with ok.AdaptiveGuard.active(baseline, state_path=str(state_path)) as g2:
        assert g2.params() == {"max_concurrency": 2.0}
        s2 = g2.propose_and_apply({"max_concurrency": 3.0})
        assert s2["decision"] == "active_proposal"
        assert s2["applied"] is True
        assert s2["proposal_id"] != s1["proposal_id"]
        assert g2.params() == {"max_concurrency": 3.0}
        fb2 = g2.record_outcome(s2["proposal_id"], reward=0.9)
        assert fb2["state"] == "settled"


def test_skill_guarded_agent_closed_loop_example(tmp_path):
    import importlib.util

    repo_root = Path(__file__).resolve().parent
    example_path = repo_root / "examples" / "python" / "skill_guarded_agent.py"
    spec = importlib.util.spec_from_file_location("skill_guarded_agent", example_path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    import sys
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)

    skills_dir = tmp_path / "skills"
    for name, desc in (
        ("code-review", "Two-stage spec compliance and code quality review"),
        ("python-wheel-matrix-ci", "Cross-platform Python wheel matrix verification"),
        ("release-check", "Release version and artifact verification"),
    ):
        skill_path = skills_dir / name / "SKILL.md"
        skill_path.parent.mkdir(parents=True, exist_ok=True)
        skill_path.write_text(
            f"---\nname: {name}\ndescription: {desc}\n---\n\n# {name}\n",
            encoding="utf-8",
        )

    summary = mod.run_demo(skills_dir, tmp_path / "state")
    assert summary["skill_count"] == 3
    assert "python-wheel-matrix-ci" in summary["skills_loaded"]

    sh = summary["shadow"]
    ac = summary["active"]
    assert sh["proposals_applied"] == 0
    assert sh["proposals_settled"] == 0
    assert ac["proposals_applied"] == ac["proposals_settled"] > 0
    assert ac["mean_success_rate"] > sh["mean_success_rate"]
    assert ac["mean_reward"] > sh["mean_reward"]
    assert ac["total_wasted_retries"] < sh["total_wasted_retries"]
    assert ac["recovery_next_version"] == ac["proposals_applied"] + 1


def test_mcp_guardrail_server_jsonrpc_lifecycle(tmp_path):
    import importlib.util
    import sys

    repo_root = Path(__file__).resolve().parent
    mod_path = repo_root / "examples" / "python" / "mcp_guardrail_server.py"
    spec = importlib.util.spec_from_file_location("mcp_guardrail_server", mod_path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)

    server = mod.OmegaMcpServer(
        baseline={"max_concurrency": 4.0, "retry_backoff_ms": 40.0},
        mode="active",
        state_path=str(tmp_path / "mcp_guard.json"),
    )

    init_resp = server.handle_request({"jsonrpc": "2.0", "id": 1, "method": "initialize"})
    assert init_resp["result"]["serverInfo"]["name"] == "omega-cognitive-kernel-guardrail"

    list_resp = server.handle_request({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    tool_names = {t["name"] for t in list_resp["result"]["tools"]}
    assert {
        "omega_guard_status",
        "omega_guard_propose",
        "omega_guard_record_outcome",
        "omega_guard_recommend_recovery",
    }.issubset(tool_names)

    prop_resp = server.handle_request(
        {
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_propose",
                "arguments": {
                    "candidate_params": {"max_concurrency": 2.0, "retry_backoff_ms": 65.0}
                },
            },
        }
    )
    prop_payload = json.loads(prop_resp["result"]["content"][0]["text"])
    assert prop_payload["applied"] is True
    assert prop_payload["params"]["max_concurrency"] == 2.0

    fb_resp = server.handle_request(
        {
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "omega_guard_record_outcome",
                "arguments": {"proposal_id": prop_payload["proposal_id"], "reward": 0.8},
            },
        }
    )
    fb_payload = json.loads(fb_resp["result"]["content"][0]["text"])
    assert fb_payload["state"] == "settled"

    rec_resp = server.handle_request(
        {
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {"name": "omega_guard_recommend_recovery", "arguments": {}},
        }
    )
    rec_payload = json.loads(rec_resp["result"]["content"][0]["text"])
    assert rec_payload["next_candidate_version"] == 2
    assert rec_payload["recovery_params"]["max_concurrency"] == 4.0


def test_agent_tool_guard_sync_and_async_tightening():
    import asyncio
    import importlib.util
    import sys

    repo_root = Path(__file__).resolve().parent
    mod_path = repo_root / "examples" / "python" / "agent_tool_guard.py"
    spec = importlib.util.spec_from_file_location("agent_tool_guard", mod_path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)

    guard = mod.ThreadSafeAdaptiveGuard.active(
        {"max_concurrency": 4.0, "retry_backoff_ms": 40.0}
    )

    @mod.guarded_tool(guard)
    async def flaky_tool(should_fail: bool) -> str:
        if should_fail:
            raise RuntimeError("429")
        return "ok"

    async def run() -> str:
        with pytest.raises(RuntimeError, match="429"):
            await flaky_tool(True)
        return await flaky_tool(False)

    assert asyncio.run(run()) == "ok"
    assert guard.params()["max_concurrency"] == 3.0
    assert guard.params()["retry_backoff_ms"] == 65.0
    assert guard.stats()["proposals_settled"] == 1


def test_adaptive_guard_bounds_and_prometheus_export():
    baseline = {"max_concurrency": 4.0, "retry_backoff_ms": 40.0}
    with ok.AdaptiveGuard.active(baseline) as guard:
        guard.set_bounds(
            {
                "max_concurrency": {"min": 1.0, "max": 8.0, "max_step_delta": 2.0},
                "retry_backoff_ms": {"min": 20.0, "max": 200.0},
            }
        )
        with pytest.raises(ValueError, match="ParameterOutOfBounds"):
            guard.propose_and_apply({"max_concurrency": 50.0, "retry_backoff_ms": 40.0})
        with pytest.raises(ValueError, match="ParameterOutOfBounds"):
            guard.propose_and_apply({"max_concurrency": 1.0, "retry_backoff_ms": 40.0})

        step = guard.propose_and_apply({"max_concurrency": 2.0, "retry_backoff_ms": 80.0})
        assert step["applied"] is True
        prom = guard.to_prometheus_text()
        assert "omega_adaptive_confirmed_version 1" in prom
        assert 'omega_adaptive_param{name="max_concurrency"} 2' in prom
        assert "omega_adaptive_reconciliation_required 0" in prom


def test_scoped_adaptive_guard_isolates_routes_and_aggregates_prometheus(tmp_path):
    import importlib.util
    import sys

    repo_root = Path(__file__).resolve().parent
    mod_path = repo_root / "examples" / "python" / "scoped_adaptive_guard.py"
    spec = importlib.util.spec_from_file_location("scoped_adaptive_guard", mod_path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)

    mgr = mod.ScopedAdaptiveGuard(tmp_path)
    openai_guard = mgr.register(
        "openai",
        {"max_concurrency": 4.0},
        mode="active",
        bounds={"max_concurrency": {"min": 1.0, "max": 8.0, "max_step_delta": 2.0}},
    )
    github_guard = mgr.register(
        "github_api",
        {"max_concurrency": 6.0},
        mode="shadow",
    )

    step = openai_guard.propose_and_apply({"max_concurrency": 2.0})
    assert step["applied"] is True
    openai_guard.record_outcome(step["proposal_id"], reward=0.8)

    gh_step = github_guard.propose_and_apply({"max_concurrency": 3.0})
    assert gh_step["applied"] is False
    assert github_guard.params() == {"max_concurrency": 6.0}

    assert mgr.scopes() == ["github_api", "openai"]
    prom = mgr.to_prometheus_text()
    assert 'omega_adaptive_confirmed_version{scope="openai"} 1' in prom
    assert 'omega_adaptive_confirmed_version{scope="github_api"} 0' in prom
    assert 'omega_adaptive_param{scope="openai",name="max_concurrency"} 2' in prom
    assert 'omega_adaptive_param{scope="github_api",name="max_concurrency"} 6' in prom


def test_adaptive_guard_constructor_bounds_and_optional_clamp():
    baseline = {"max_concurrency": 4.0, "retry_backoff_ms": 40.0}
    bounds = {
        "max_concurrency": {"min": 1.0, "max": 8.0, "max_step_delta": 2.0},
        "retry_backoff_ms": {"min": 20.0, "max": 200.0},
    }
    with ok.AdaptiveGuard.active(baseline, bounds=bounds) as guard:
        # Fail-closed by default when clamp=False
        with pytest.raises(ValueError, match="ParameterOutOfBounds"):
            guard.propose_and_apply({"max_concurrency": 99.0, "retry_backoff_ms": 40.0})

        # Helper clamp_params previews the clamped dict
        preview = guard.clamp_params({"max_concurrency": 99.0, "retry_backoff_ms": 500.0})
        assert preview == {"max_concurrency": 6.0, "retry_backoff_ms": 200.0}

        # clamp=True clamps step_delta and [min, max] before proposing and applying
        step1 = guard.propose_and_apply(
            {"max_concurrency": 99.0, "retry_backoff_ms": 500.0},
            clamp=True,
        )
        assert step1["applied"] is True
        assert step1["params"] == {"max_concurrency": 6.0, "retry_backoff_ms": 200.0}
        guard.record_outcome(step1["proposal_id"], reward=0.8)

        # Second clamped step reaches max=8.0
        step2 = guard.propose_and_apply(
            {"max_concurrency": 99.0, "retry_backoff_ms": 10.0},
            clamp=True,
        )
        assert step2["applied"] is True
        assert step2["params"] == {"max_concurrency": 8.0, "retry_backoff_ms": 20.0}


def test_native_scoped_adaptive_guard_lifecycle_and_restart(tmp_path):
    with ok.ScopedAdaptiveGuard(tmp_path) as mgr:
        with pytest.raises(ValueError, match="scope name must not be empty"):
            mgr.register("   ", {"max_concurrency": 4.0})
        with pytest.raises(KeyError, match="unregistered guard scope"):
            mgr.guard("missing")

        openai = mgr.register(
            "openai",
            {"max_concurrency": 4.0},
            mode="active",
            bounds={"max_concurrency": {"min": 1.0, "max": 8.0, "max_step_delta": 2.0}},
        )
        mgr.register("github_api", {"max_concurrency": 6.0}, mode="shadow")

        # Direct call via manager delegates to the same shared Rust guard
        step = mgr.propose_and_apply("openai", {"max_concurrency": 99.0}, clamp=True)
        assert step["applied"] is True
        assert step["params"]["max_concurrency"] == 6.0
        assert openai.params()["max_concurrency"] == 6.0
        mgr.record_outcome("openai", step["proposal_id"], reward=0.9)

        stats = mgr.all_stats()
        assert set(stats.keys()) == {"github_api", "openai"}
        assert stats["openai"]["proposals_settled"] == 1

        prom = mgr.to_prometheus_text()
        assert 'omega_adaptive_param{scope="openai",name="max_concurrency"} 6' in prom
        assert 'omega_adaptive_param{scope="github_api",name="max_concurrency"} 6' in prom
        assert prom.count("# TYPE omega_adaptive_confirmed_version gauge") == 1

        assert mgr.remove("github_api") is True
        assert mgr.scopes() == ["openai"]

    # Reopening from the same state_dir preserves persisted scope state and bounds.
    reloaded = ok.ScopedAdaptiveGuard(tmp_path)
    with pytest.raises(ValueError, match="ParameterOutOfBounds"):
        reloaded.register("openai", {"max_concurrency": 4.0}, mode="active").propose_and_apply(
            {"max_concurrency": 99.0}
        )
    assert reloaded.params("openai") == {"max_concurrency": 6.0}

    step = reloaded.propose_and_apply("openai", {"max_concurrency": 4.0})
    assert step["applied"] is True
    restarted = ok.ScopedAdaptiveGuard(tmp_path)
    restarted.register("openai", {"max_concurrency": 4.0}, mode="active")
    feedback = restarted.record_outcome("openai", step["proposal_id"], reward=0.8)
    assert feedback["state"] == "settled"

    # Distinct scopes sanitizing to the same filename must fail closed in file-backed mode
    reloaded.register("api/v1", {"max_concurrency": 4.0}, mode="shadow")
    with pytest.raises(ValueError, match="collides"):
        reloaded.register("api:v1", {"max_concurrency": 4.0}, mode="shadow")

    # PEP 561 .pyi type stub must be syntactically valid Python
    stub_path = Path(__file__).resolve().parent / "bindings" / "python" / "omega_cognitive_kernel_python.pyi"
    compile(stub_path.read_text(encoding="utf-8"), str(stub_path), "exec")


def test_attribution_tracker_hysteresis_and_classification():
    tracker = ok.AttributionTracker(
        min_sensor_confidence=0.5,
        healthy_error_threshold=0.35,
        enter_not_shan_streak=2,
        recover_shan_streak=2,
    )
    assert tracker.regime() == "shan"

    s1 = tracker.observe(0.80, sensor_confidence=0.20)
    assert s1["attribution"] == "sensor"
    assert s1["regime"] == "shan"
    assert tracker.bad_streak() == 1

    s2 = tracker.observe(0.75, sensor_confidence=0.95)
    assert s2["attribution"] == "model"
    assert s2["regime"] == "not_shan"
    assert tracker.regime() == "not_shan"

    s3 = tracker.observe(0.10, sensor_confidence=0.95, input_valid=False)
    assert s3["attribution"] == "input"

    tracker.observe(0.10, sensor_confidence=0.95)
    s5 = tracker.observe(0.10, sensor_confidence=0.95)
    assert s5["attribution"] == "none"
    assert s5["regime"] == "shan"
    assert tracker.good_streak() == 2


def test_runtime_controller_self_model_and_status(tmp_path):
    ctrl = ok.RuntimeController(tmp_path)
    sm = ctrl.self_model()
    assert sm["health_score_bps"] == 10000
    assert len(sm["declared_boundaries"]) == 5
    assert sm["tool_reliability"] == {}

    status = ctrl.status()
    assert status["self_model"] is None

    # Persisted self_model.json is picked up by both self_model() and status()
    persisted = dict(sm)
    persisted["charter_blocks"] = 2
    persisted["health_score_bps"] = 9200
    (tmp_path / "self_model.json").write_text(json.dumps(persisted), encoding="utf-8")

    sm2 = ctrl.self_model()
    assert sm2["charter_blocks"] == 2
    assert sm2["health_score_bps"] == 9200
    assert ctrl.status()["self_model"]["charter_blocks"] == 2


def test_runtime_controller_expands_tilde_state_dir(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    ctrl = ok.RuntimeController("~/.omega-runtime")
    assert ctrl.state_dir == str(tmp_path / ".omega-runtime")


def test_dual_brain_controller_full_lifecycle_persistence_and_safety(tmp_path):
    macro_file = tmp_path / "alaya_macros.json"
    ks_file = tmp_path / "kill.switch"

    ctrl = ok.DualBrainController(
        fast_confidence_threshold=0.75,
        enter_not_shan_streak=1,
        recover_shan_streak=1,
        kill_switch_path=str(ks_file),
        macro_store_path=str(macro_file),
        fast_usd_per_million_tokens=0.0,
        slow_usd_per_million_tokens=5.0,
    )

    # 1. Destructive action without approval token is blocked fail-closed.
    blocked = ctrl.route_fast(
        "billing.internal",
        "h-bill",
        "click",
        "#wire-now",
        "destructive",
        0.99,
    )
    assert blocked["decision"] == "require_approval"

    # 2. Fast step fails post-action verification -> enters NotShan.
    fast_ok = ctrl.route_fast(
        "portal.internal",
        "h-modal",
        "click",
        "#export",
        "click_safe",
        0.92,
        fast_tokens=180,
    )
    assert fast_ok["decision"] == "execute_fast"
    v_fail = ctrl.record_verification(
        "portal.internal",
        "export report",
        "click",
        "#export",
        "click_safe",
        "h-modal",
        "h-modal",
        False,
        False,
        0.80,
    )
    assert v_fail["regime"] == "not_shan"

    # 3. SlowPlanner recovers -> ShanAgain + auto-distills macro to disk.
    slow_dec = ctrl.apply_slow_plan(
        "click",
        "#dismiss-modal",
        "click_safe",
        "dismiss blocking modal",
        slow_tokens=1450,
    )
    assert slow_dec["decision"] == "execute_slow"
    v_rec = ctrl.record_verification(
        "portal.internal",
        "export report",
        "click",
        "#dismiss-modal",
        "click_safe",
        "h-modal",
        "h-clear",
        True,
        True,
        0.05,
    )
    assert v_rec["regime"] == "shan_again"
    assert v_rec["distilled_macro_id"] is not None
    assert v_rec["active_macros"] == 1
    assert macro_file.exists()

    # 4. Cross-restart persistence: fresh controller reloads macro & replays with 0 slow calls.
    ctrl2 = ok.DualBrainController(macro_store_path=str(macro_file))
    macro = ctrl2.lookup_macro("portal.internal", "h-modal", "export report", record_hit=True)
    assert macro is not None
    assert macro["steps"][0]["target"] == "#dismiss-modal"
    stats2 = ctrl2.stats()
    assert stats2["active_macros"] == 1
    assert stats2["macro_replays_total"] == 1
    assert stats2["slow_escalations"] == 0

    # 5. Prometheus metrics export works and includes cost + active macros.
    prom = ctrl.prometheus_metrics()
    assert "omega_dual_brain_fast_steps_total" in prom
    assert "omega_dual_brain_estimated_cost_usd" in prom

    # 6. Tampered disk file with destructive step is rejected fail-closed.
    tampered = macro_file.read_text(encoding="utf-8").replace('"click_safe"', '"destructive"')
    macro_file.write_text(tampered, encoding="utf-8")
    with pytest.raises(ValueError, match="destructive"):
        ok.DualBrainController(macro_store_path=str(macro_file))

    # 7. File-backed kill switch halts routing immediately.
    ks_file.write_text("operator emergency stop\n", encoding="utf-8")
    assert ctrl.is_halted() is True
    halted = ctrl.route_fast("portal.internal", "h-clear", "click", "#export", "click_safe", 0.99)
    assert halted["decision"] == "halted"
