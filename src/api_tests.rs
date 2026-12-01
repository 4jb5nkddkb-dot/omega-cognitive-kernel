use super::*;
use crate::l0::decision::DecisionMaker;
use std::env::temp_dir;
use std::io::Write;

#[test]
fn kernel_accessors_and_debug_work() {
    let mut kernel = Kernel::with_state_path(PathBuf::from("initial_state.json"));
    let _ = kernel.inner();
    let _ = kernel.inner_mut();

    let self_modify = kernel.l1_self_modify_enabled();
    kernel.set_l1_self_modify_enabled(!self_modify);
    assert_eq!(kernel.l1_self_modify_enabled(), !self_modify);

    assert_eq!(kernel.state_path(), Path::new("initial_state.json"));
    kernel.set_state_path("updated_state.json");
    assert_eq!(kernel.state_path(), Path::new("updated_state.json"));

    let orig_autosave = kernel.autosave();
    kernel.set_autosave(!orig_autosave);
    assert_eq!(kernel.autosave(), !orig_autosave);

    let orig_cp = kernel.auto_checkpoint_on_patch();
    kernel.set_auto_checkpoint_on_patch(!orig_cp);
    assert_eq!(kernel.auto_checkpoint_on_patch(), !orig_cp);

    let orig_traj = kernel.dump_trajectory();
    kernel.set_dump_trajectory(!orig_traj);
    assert_eq!(kernel.dump_trajectory(), !orig_traj);

    let orig_redact = kernel.redact_user_content();
    kernel.set_redact_user_content(!orig_redact);
    assert_eq!(kernel.redact_user_content(), !orig_redact);

    assert!(kernel.external_loop_state().is_none());
    kernel.set_external_loop_state(None);
    assert!(kernel.external_loop_state().is_none());

    let _ = kernel.audit_max_bytes();

    let dbg = format!("{:?}", kernel);
    assert!(dbg.contains("Kernel"));
    assert!(dbg.contains("state_path"));
    assert!(dbg.contains("has_external_loop_state"));
}

struct FailingExecutor(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl crate::l0::executor::Executor for FailingExecutor {
    fn execute(&mut self, _actions: &[crate::types::Action]) -> Result<Vec<serde_json::Value>> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(OmegaError::Persist("injected executor uncertainty".into()))
    }
}

struct BlockingFailingExecutor {
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    entered: std::sync::mpsc::SyncSender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

impl crate::l0::executor::Executor for BlockingFailingExecutor {
    fn execute(&mut self, _actions: &[crate::types::Action]) -> Result<Vec<serde_json::Value>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = self.entered.send(());
        let _ = self.release.recv();
        Err(OmegaError::Persist("injected executor uncertainty".into()))
    }
}

#[test]
fn disabled_l1_is_not_a_patch_rejection_and_disabled_checkpoint_keeps_acceptance() {
    let dir = temp_dir().join(format!("omega-audit-patch-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("state.json");
    let mut kernel = Kernel::with_state_path(path);
    kernel.autosave = false;
    kernel.dump_trajectory = false;
    kernel.step("disabled means no candidate").unwrap();
    assert_eq!(kernel.audit_summary().unwrap().patches_rejected, 0);

    kernel.auto_checkpoint_on_patch = false;
    kernel.set_l2_enabled(false);
    kernel.inner.l1.self_modify_enabled = true;
    kernel.inner.l1.steps_since_last_patch = 10;
    kernel.inner.l1.reflector.error_threshold = 0.15;
    kernel.inner.l0.memory.cas.avg_prediction_error = 0.6;
    let result = kernel.step("force a validated patch").unwrap();
    assert!(result.l1.patched);
    let summary = kernel.audit_summary().unwrap();
    assert_eq!(summary.patches_accepted, 1);
    assert_eq!(summary.patches_rejected, 0);
    assert_eq!(summary.checkpoints, 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn event_hook_fires() {
    let path = temp_dir().join(format!("omega-hook-{}.json", crate::new_uuid()));
    let mut k = Kernel::with_state_path(&path);
    k.autosave = false;
    let fired = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let f2 = fired.clone();
    k.set_event_hook(move |_| {
        f2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let _ = k.step("test");
    assert!(fired.load(std::sync::atomic::Ordering::SeqCst) >= 1);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn privacy_redacts_user_text_from_all_kernel_persistence_paths() {
    let dir = temp_dir().join(format!("omega-privacy-{}", crate::new_uuid()));
    let _ = std::fs::remove_dir_all(&dir);
    let state_path = dir.join("state.json");
    let mut kernel = Kernel::with_state_path(&state_path);
    kernel.autosave = false;
    kernel.redact_user_content = true;

    let goal_secret = "private-goal-needle";
    let task_secret = "private-task-needle";
    let label_secret = "private-label-needle";
    let hook_saw_original_goal = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hook_flag = hook_saw_original_goal.clone();
    kernel.set_event_hook(move |event| {
        if let AuditEvent::Step { goal, .. } = event {
            hook_flag.store(goal == goal_secret, std::sync::atomic::Ordering::SeqCst);
        }
    });
    let step_id = crate::new_uuid();
    kernel.step_with_id(step_id, goal_secret).unwrap();
    assert!(hook_saw_original_goal.load(std::sync::atomic::Ordering::SeqCst));
    let journal_dir = dir.join("state.json.step-journal");
    let journal_path = journal_dir.join(format!("{step_id}.jsonl"));
    let journal_contents = std::fs::read_to_string(&journal_path).unwrap();
    assert!(!journal_contents.contains(goal_secret));
    assert!(journal_contents.contains("\"goal\":\"[REDACTED]\""));
    let expected_digest = step_goal_digest(goal_secret);
    assert!(journal_contents.contains(&format!("\"goal_digest\":\"{expected_digest}\"")));
    assert!(matches!(
        kernel.step_with_id(step_id, goal_secret),
        Err(OmegaError::StepAlreadyCommitted { .. })
    ));
    assert!(matches!(
        kernel.step_with_id(step_id, "a different goal"),
        Err(OmegaError::StepIdConflict { .. })
    ));
    let mut restarted = Kernel::with_state_path(state_path.clone());
    restarted.autosave = false;
    restarted.redact_user_content = true;
    assert!(matches!(
        restarted.step_with_id(step_id, goal_secret),
        Err(OmegaError::StepAlreadyCommitted { .. })
    ));
    kernel.audit_task(task_secret, 0.8, 1).unwrap();
    let checkpoint = kernel.checkpoint(label_secret).unwrap();
    kernel.save().unwrap();

    let snapshot_json = kernel.snapshot_json().unwrap();
    let audit_path = dir.join("audit.jsonl");
    let trajectory_path = dir.join("trajectory.jsonl");
    let checkpoint_dir = dir.join("checkpoints");
    let checkpoint_meta = checkpoint_dir.join(format!("{}.meta.json", checkpoint.id));
    let checkpoint_state = checkpoint_dir.join(format!("{}.state.json", checkpoint.id));
    let files = [
        std::fs::read_to_string(&state_path).unwrap(),
        std::fs::read_to_string(&audit_path).unwrap(),
        std::fs::read_to_string(&trajectory_path).unwrap(),
        std::fs::read_to_string(&checkpoint_meta).unwrap(),
        std::fs::read_to_string(&checkpoint_state).unwrap(),
        snapshot_json,
        journal_contents,
    ];
    for contents in &files {
        assert!(!contents.contains(goal_secret), "{contents}");
        assert!(!contents.contains(task_secret), "{contents}");
        assert!(!contents.contains(label_secret), "{contents}");
        assert!(contents.contains("[REDACTED]") || contents.contains("\"[REDACTED]\""));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&journal_dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&journal_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&state_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&audit_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&trajectory_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&checkpoint_dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&checkpoint_meta)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&checkpoint_state)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn snapshot_json_roundtrips_l2_state_at_arbitrary_step() {
    let source_path = temp_dir().join(format!("omega-hot-source-{}.json", crate::new_uuid()));
    let restored_path = temp_dir().join(format!("omega-hot-restored-{}.json", crate::new_uuid()));
    let mut source = Kernel::with_state_path(&source_path);
    source.autosave = false;
    source.dump_trajectory = false;
    for _ in 0..4 {
        source
            .step("maintain coherent self-model omega dayan")
            .unwrap();
    }
    source.inner.l2.in_fixed_point = true;
    source.inner.l2.dwell_steps = 7;
    source.inner.l2.defensive_mode = true;
    source.inner.l2.awaiting_consequence = true;
    source.inner.l2.commit_cooldown_remaining = 3;
    source.inner.l2.negative_reward_streak = 2;

    let json = source.snapshot_json().unwrap();
    let mut restored = Kernel::with_state_path(&restored_path);
    restored.autosave = false;
    restored.dump_trajectory = false;
    restored.apply_snapshot_json(&json).unwrap();

    assert_eq!(restored.inner.total_steps, source.inner.total_steps);
    assert!(restored.inner.l2.in_fixed_point);
    assert_eq!(restored.inner.l2.dwell_steps, 7);
    assert!(restored.inner.l2.defensive_mode);
    assert!(restored.inner.l2.awaiting_consequence);
    assert_eq!(restored.inner.l2.commit_cooldown_remaining, 3);
    assert_eq!(
        restored.inner.l2.detector.history.len(),
        source.inner.l2.detector.history.len()
    );

    restored.step("continue after hot restore").unwrap();
    assert_eq!(restored.inner.total_steps, source.inner.total_steps + 1);

    let _ = std::fs::remove_file(&source_path);
    let _ = std::fs::remove_file(&restored_path);
}

#[test]
fn cas_counter_snapshot_at_maximum_saturates_on_update() {
    let path = temp_dir().join(format!("omega-cas-max-{}.json", crate::new_uuid()));
    let mut kernel = Kernel::with_state_path(&path);
    kernel.autosave = false;
    kernel.dump_trajectory = false;

    let mut snapshot = kernel.snapshot();
    snapshot.cas_total_steps = u64::MAX;
    kernel.apply_snapshot(snapshot);
    assert_eq!(kernel.snapshot().cas_total_steps, u64::MAX);

    let trajectory = crate::types::Trajectory {
        observations: vec![],
        predictions: vec![],
        actions: vec![],
        outcomes: vec![],
        prediction_errors: vec![0.25],
        meta: alloc::collections::BTreeMap::new(),
    };
    kernel.inner.l0.memory.cas.update(&trajectory);

    assert_eq!(kernel.snapshot().cas_total_steps, u64::MAX);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn restart_preserves_l1_self_modify_flag() {
    // Enable L1 self-modify, save, "restart" (reload from disk), verify the
    // switch is still on rather than falling back to the safe default-off.
    let path = temp_dir().join(format!("omega-restart-l1-{}.json", crate::new_uuid()));
    let mut k = Kernel::with_state_path(&path);
    k.autosave = false;
    k.dump_trajectory = false;
    k.inner.l1.self_modify_enabled = true;
    k.save().unwrap();

    let mut restarted = Kernel::with_state_path(&path);
    restarted.load().unwrap();
    assert!(
        restarted.inner.l1.self_modify_enabled,
        "L1 self-modify flag must survive restart"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn restart_preserves_l1_patch_cooldown() {
    // After accepting a patch the cooldown counter resets to 0; a restart
    // must not reset it back to the warm default (which would let a patch
    // fire immediately again).
    let path = temp_dir().join(format!("omega-restart-cd-{}.json", crate::new_uuid()));
    let mut k = Kernel::with_state_path(&path);
    k.autosave = false;
    k.dump_trajectory = false;
    k.inner.l1.self_modify_enabled = true;
    k.inner.l1.steps_since_last_patch = 1;
    k.save().unwrap();

    let mut restarted = Kernel::with_state_path(&path);
    restarted.load().unwrap();
    assert_eq!(
        restarted.inner.l1.steps_since_last_patch, 1,
        "patch cooldown must survive restart"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn restart_preserves_l2_rollback_effect_for_negative_feedback() {
    // Simulate an L2 commit that stored the pre-commit policy in
    // rollback_effect, restart, then feed negative feedback and verify the
    // old policy is actually restored.
    let path = temp_dir().join(format!("omega-restart-l2rb-{}.json", crate::new_uuid()));
    let prior = crate::types::RuleEffect {
        error_damping: 0.33,
        explore_bonus: 0.21,
        ..crate::types::RuleEffect::default()
    };
    let mut k = Kernel::with_state_path(&path);
    k.autosave = false;
    k.dump_trajectory = false;
    // Pre-commit policy preserved for rollback.
    k.inner.l2.rollback_effect = Some(prior.clone());
    // Current policy is the post-commit (worse) one.
    k.inner.l0.memory.cognitive_effect.error_damping = 0.95;
    k.save().unwrap();

    let mut restarted = Kernel::with_state_path(&path);
    restarted.load().unwrap();
    assert!(
        restarted.inner.l2.rollback_effect.is_some(),
        "rollback_effect must survive restart"
    );

    // Negative feedback triggers rollback to the pre-commit policy.
    restarted.observe_l2_consequence(-1.0, 1.0, 0.0);
    assert!(
        (restarted.inner.l0.memory.cognitive_effect.error_damping - 0.33).abs() < 1e-9,
        "negative feedback after restart must roll back to the preserved policy"
    );
    assert!(restarted.inner.l2.rollback_effect.is_none());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn l2_observes_without_l1_self_modification() {
    // L1 and L2 have independent switches. L2 may calculate candidates with
    // L1 disabled, but only a validated KL policy can influence L0: the
    // retired additive RuleEffect channel must never fire implicitly.
    let dir = temp_dir().join(format!("omega-l2gate-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("state.json");
    let mut k = Kernel::with_state_path(path.clone());
    k.autosave = false;
    k.dump_trajectory = false;
    k.auto_checkpoint_on_patch = false;
    k.set_l2_enabled(true);
    k.inner
        .l1
        .store
        .active
        .insert("cognitive_rules".into(), "self-model bias damp rule".into());
    let before = k.inner.l0.memory.cognitive_effect.clone();
    let mut saw_observation = false;
    for _ in 0..24 {
        let result = k.step("maintain coherent self-model omega dayan").unwrap();
        saw_observation |= result.l2.dayan_residual.is_finite();
        assert!(result.l2.effect_nudge.is_none());
        assert!(!result.l1.patched);
    }
    let after = &k.inner.l0.memory.cognitive_effect;
    assert!(saw_observation);
    assert_eq!(before.error_damping, after.error_damping);
    assert_eq!(before.explore_bonus, after.explore_bonus);
    assert_eq!(before.risk_tolerance, after.risk_tolerance);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn step_propagates_audit_append_failure() {
    // A directory at audit.jsonl makes only the audit append fail; the
    // executor and the step journal remain writable.
    let dir = temp_dir().join(format!("omega-audit-failure-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");
    std::fs::create_dir(dir.join("audit.jsonl")).unwrap();
    let mut k = Kernel::with_state_path(state_path.clone());
    k.autosave = false;
    k.dump_trajectory = false;
    let step_id = crate::new_uuid();
    let before_steps = k.inner.total_steps;

    let first = k.step_with_id(step_id, "audit failure after executor success");
    assert!(matches!(
        first,
        Err(OmegaError::StepCommitIncomplete { .. })
    ));
    assert_eq!(k.inner.total_steps, before_steps + 1);
    let record = read_step_journal(&state_path, step_id).unwrap().unwrap();
    assert_eq!(record.status, StepJournalStatus::Executed);

    let retry = k.step_with_id(step_id, "audit failure after executor success");
    assert!(matches!(
        retry,
        Err(OmegaError::StepCommitIncomplete { .. })
    ));
    assert_eq!(
        k.inner.total_steps,
        before_steps + 1,
        "retry must not re-execute"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn step_fails_closed_when_audit_size_limit_is_reached() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let dir = temp_dir().join(format!("omega-audit-limit-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");
    let mut k = Kernel::with_state_path(state_path);
    k.autosave = false;
    k.dump_trajectory = false;
    k.set_audit_max_bytes(0);
    let calls = Arc::new(AtomicUsize::new(0));
    let hook_calls = Arc::clone(&calls);
    k.set_event_hook(move |_| {
        hook_calls.fetch_add(1, Ordering::SeqCst);
    });

    let error = k
        .step_with_id(crate::new_uuid(), "limit audit growth")
        .unwrap_err();
    assert!(matches!(&error, OmegaError::StepCommitIncomplete { .. }));
    assert!(
        format!("{error:?}").contains("audit log size limit exceeded"),
        "{error:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!dir.join("audit.jsonl").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn step_propagates_autosave_failure() {
    // A directory at state.json blocks only the final atomic state replace;
    // audit and journal writes are still available.
    let dir = temp_dir().join(format!("omega-autosave-failure-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");
    std::fs::create_dir(&state_path).unwrap();
    let mut k = Kernel::with_state_path(state_path.clone());
    k.autosave = true;
    k.dump_trajectory = false;
    let step_id = crate::new_uuid();
    let before_steps = k.inner.total_steps;

    let first = k.step_with_id(step_id, "autosave failure after executor success");
    assert!(matches!(
        first,
        Err(OmegaError::StepCommitIncomplete { .. })
    ));
    assert_eq!(k.inner.total_steps, before_steps + 1);
    let record = read_step_journal(&state_path, step_id).unwrap().unwrap();
    assert_eq!(record.status, StepJournalStatus::Executed);

    let retry = k.step_with_id(step_id, "autosave failure after executor success");
    assert!(matches!(
        retry,
        Err(OmegaError::StepCommitIncomplete { .. })
    ));
    assert_eq!(
        k.inner.total_steps,
        before_steps + 1,
        "retry must not re-execute"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn step_pre_dispatch_failure_can_safely_retry_with_the_same_id() {
    let dir = temp_dir().join(format!("omega-safe-retry-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");
    let mut kernel = Kernel::with_state_path(state_path.clone());
    kernel.autosave = false;
    kernel.dump_trajectory = false;
    let step_id = crate::new_uuid();
    let before_steps = kernel.inner.total_steps;

    let first = kernel.step_with_id_inner(step_id, "retry after pre-dispatch failure", || {
        Err(OmegaError::Persist("injected pre-dispatch failure".into()))
    });
    assert!(matches!(first, Err(OmegaError::StepNotExecuted { .. })));
    assert_eq!(
        kernel.inner.total_steps, before_steps,
        "failed attempt rolls back"
    );
    let first_record = read_step_journal(&state_path, step_id).unwrap().unwrap();
    assert_eq!(first_record.status, StepJournalStatus::NotExecuted);
    assert_eq!(first_record.attempt, 1);

    kernel.redact_user_content = true;
    kernel
        .step_with_id(step_id, "retry after pre-dispatch failure")
        .unwrap();
    assert_eq!(kernel.inner.total_steps, before_steps + 1);
    let final_record = read_step_journal(&state_path, step_id).unwrap().unwrap();
    assert_eq!(final_record.status, StepJournalStatus::Committed);
    assert_eq!(final_record.attempt, 2);
    assert_eq!(final_record.goal, "[REDACTED]");
    let expected_digest = step_goal_digest("retry after pre-dispatch failure");
    assert_eq!(
        final_record.goal_digest.as_deref(),
        Some(expected_digest.as_str())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(any(unix, windows))]
#[test]
fn concurrent_same_step_id_does_not_dispatch_twice() {
    let dir = temp_dir().join(format!("omega-concurrent-step-id-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    let mut first = Kernel::with_adapters_and_path(
        MultiModalObserver::new(),
        BlockingFailingExecutor {
            calls: calls.clone(),
            entered: entered_tx,
            release: release_rx,
        },
        ConstrainedDecisionMaker,
        state_path.clone(),
    );
    first.autosave = false;
    first.dump_trajectory = false;
    let step_id = crate::new_uuid();
    let goal = "concurrent idempotency retry";

    let first_attempt = std::thread::spawn(move || first.step_with_id(step_id, goal));
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("first caller should reach the executor while holding its ID lock");

    let mut second = Kernel::with_adapters_and_path(
        MultiModalObserver::new(),
        FailingExecutor(calls.clone()),
        ConstrainedDecisionMaker,
        state_path.clone(),
    );
    second.autosave = false;
    second.dump_trajectory = false;
    assert!(matches!(
        second.step_with_id(step_id, goal),
        Err(OmegaError::ExecutionBlocked(_))
    ));
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "a concurrent retry must not reach its executor"
    );

    let mut independent = Kernel::with_adapters_and_path(
        MultiModalObserver::new(),
        FailingExecutor(calls.clone()),
        ConstrainedDecisionMaker,
        state_path.clone(),
    );
    independent.autosave = false;
    independent.dump_trajectory = false;
    assert!(matches!(
        independent.step_with_id(crate::new_uuid(), goal),
        Err(OmegaError::StepExecutionOutcomeUnknown { .. })
    ));
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "different step IDs should use independent locks"
    );

    release_tx.send(()).unwrap();
    assert!(matches!(
        first_attempt.join().unwrap(),
        Err(OmegaError::StepExecutionOutcomeUnknown { .. })
    ));
    assert!(matches!(
        second.step_with_id(step_id, goal),
        Err(OmegaError::StepExecutionOutcomeUnknown { .. })
    ));
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "a retry after the uncertain outcome must not dispatch again"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn executor_error_is_unknown_and_same_id_does_not_dispatch_again() {
    let dir = temp_dir().join(format!("omega-unknown-outcome-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut kernel = Kernel::with_adapters_and_path(
        MultiModalObserver::new(),
        FailingExecutor(calls.clone()),
        ConstrainedDecisionMaker,
        state_path.clone(),
    );
    kernel.autosave = false;
    kernel.dump_trajectory = false;
    let step_id = crate::new_uuid();
    let goal = "executor may have produced an external effect";

    assert!(matches!(
        kernel.step_with_id(step_id, goal),
        Err(OmegaError::StepExecutionOutcomeUnknown { .. })
    ));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let record = read_step_journal(&state_path, step_id).unwrap().unwrap();
    assert_eq!(record.status, StepJournalStatus::Dispatching);

    assert!(matches!(
        kernel.step_with_id(step_id, goal),
        Err(OmegaError::StepExecutionOutcomeUnknown { .. })
    ));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn committed_step_id_is_not_replayed_and_rejects_a_different_goal() {
    let dir = temp_dir().join(format!("omega-committed-id-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");
    let mut kernel = Kernel::with_state_path(state_path.clone());
    kernel.autosave = false;
    kernel.dump_trajectory = false;
    let step_id = crate::new_uuid();
    let goal = "commit this request exactly once";

    kernel.step_with_id(step_id, goal).unwrap();
    let committed_steps = kernel.inner.total_steps;
    let record = read_step_journal(&state_path, step_id).unwrap().unwrap();
    assert_eq!(record.status, StepJournalStatus::Committed);

    assert!(matches!(
        kernel.step_with_id(step_id, goal),
        Err(OmegaError::StepAlreadyCommitted { .. })
    ));
    assert!(matches!(
        kernel.step_with_id(step_id, "a different request"),
        Err(OmegaError::StepIdConflict { .. })
    ));
    assert_eq!(kernel.inner.total_steps, committed_steps);

    let mut restarted = Kernel::with_state_path(state_path.clone());
    restarted.autosave = false;
    restarted.dump_trajectory = false;
    assert!(matches!(
        restarted.step_with_id(step_id, goal),
        Err(OmegaError::StepAlreadyCommitted { .. })
    ));
    assert_eq!(
        restarted.inner.total_steps, 0,
        "restart must not replay the step"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn repeated_l2_feedback_does_not_update_twice() {
    let path = temp_dir().join(format!("omega-idempotent-{}.json", crate::new_uuid()));
    let mut kernel = Kernel::with_bandit_ucb(path);
    kernel.autosave = false;
    kernel.auto_checkpoint_on_patch = false;
    kernel.dump_trajectory = false;
    kernel
        .step("maintain coherent self-model omega dayan")
        .unwrap();
    kernel.observe_l2_feedback(1.0, 0.1, false, 0.1, [0.8, 0.2]);
    let observations = kernel.inner.l2.controller.observations;
    let rounds = kernel.inner.l2.controller.experts.rounds;
    kernel.observe_l2_feedback(0.0, 0.9, true, -1.0, [0.2, 0.8]);
    assert_eq!(kernel.inner.l2.controller.observations, observations);
    assert_eq!(kernel.inner.l2.controller.experts.rounds, rounds);
}

#[test]
fn snapshot_preserves_valid_policy_queue_and_rejects_malformed_commit() {
    let path = temp_dir().join(format!("omega-policy-restore-{}.json", crate::new_uuid()));
    let mut kernel = Kernel::with_bandit_ucb(path);
    kernel.autosave = false;
    kernel.dump_trajectory = false;
    let policy = crate::types::L2Policy {
        prior: [0.8, 0.2],
        beta: 0.4,
        alpha: 0.2,
        committed: true,
        expert: 1,
        expert_probabilities: [0.05, 0.85, 0.05, 0.05],
        gate_state: crate::l2::control::L2GateState::Active,
        confidence: 0.9,
        spectral_weighting: false,
    };
    kernel.set_l2_enabled(true);
    kernel.inner.l2.controller.gate_state = crate::l2::control::L2GateState::Active;
    kernel.inner.l2.pending_policy = policy;
    kernel.inner.l2.controller.feedback_settled = true;
    kernel.inner.l2.controller.retire_requested = true;

    let mut restored = Kernel::with_bandit_ucb(&kernel.state_path);
    restored.apply_snapshot(kernel.snapshot());
    assert_eq!(restored.inner.l2.pending_policy, policy);
    // The pending policy survives the snapshot; L0 receives it at the next
    // cycle boundary, rather than silently executing during restoration.
    assert_eq!(
        restored.inner.l0.decision.snapshot().l2_policy,
        crate::types::L2Policy::default()
    );
    assert!(!restored.inner.l2.controller.feedback_settled);
    assert!(!restored.inner.l2.controller.retire_requested);

    let mut malformed = kernel.snapshot();
    malformed.l2_pending_policy.prior = [f64::NAN, 0.5];
    restored.apply_snapshot(malformed);
    assert_eq!(
        restored.inner.l2.pending_policy,
        crate::types::L2Policy::default()
    );
    assert_eq!(
        restored.inner.l0.decision.snapshot().l2_policy,
        crate::types::L2Policy::default()
    );
    let _ = std::fs::remove_file(kernel.state_path);
}

#[test]
fn checkpoint_and_rollback_emit_audit_events() {
    // Unique subdirectory so the shared `<parent>/audit.jsonl` and
    // `<parent>/checkpoints/` sidecars are isolated per test.
    let dir = temp_dir().join(format!("omega-audit-ops-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("state.json");
    let mut k = Kernel::with_state_path(path.clone());
    k.autosave = false;
    k.dump_trajectory = false;
    k.step("create checkpoint").unwrap();
    let checkpoint = k.checkpoint("before rollback").unwrap();
    k.step("change state").unwrap();
    k.rollback(checkpoint.id).unwrap();

    let summary = k.audit_summary().unwrap();
    assert_eq!(summary.checkpoints, 1);
    assert_eq!(summary.rollbacks, 1);
    let records = k.audit_tail(20).unwrap();
    assert!(records.iter().any(|record| matches!(
        &record.event,
        AuditEvent::Checkpoint { checkpoint_id, .. } if *checkpoint_id == checkpoint.id
    )));
    assert!(records.iter().any(|record| matches!(
        record.event,
        AuditEvent::Rollback { checkpoint_id, step_before: 2 } if checkpoint_id == checkpoint.id
    )));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn l1_effect_rollback_is_independent_of_restored_error() {
    let path = temp_dir().join(format!("omega-l1-effect-rb-{}.json", crate::new_uuid()));
    let mut kernel = Kernel::with_bandit_ucb(path);
    kernel.autosave = false;
    kernel.auto_checkpoint_on_patch = false;
    kernel.inner.l1.previous_effect = Some(crate::types::RuleEffect::default());
    kernel.inner.l1.pending_rollback = true;
    kernel.inner.l0.memory.cognitive_effect.error_damping = 1.4;
    assert!(kernel.observe_l1_consequence(0.1));
    assert_eq!(kernel.inner.l0.memory.cognitive_effect.error_damping, 1.0);
    assert!(!kernel.observe_l1_consequence(-0.1));
    kernel.inner.l0.decision.observe_with_feedback(
        0,
        1.0,
        crate::types::DecisionFeedback {
            l1_rollback: true,
            error_delta: -0.1,
            ..crate::types::DecisionFeedback::default()
        },
    );
    let decision = kernel.inner.l0.decision.l2_decision().unwrap();
    assert_eq!(decision.rollback_count, 1);
    assert!(decision.adjusted_reward.unwrap() < 1.0);
    let _ = std::fs::remove_file(kernel.state_path);
}

#[test]
fn committed_policy_executes_then_settles_its_actual_consequence() {
    let dir = temp_dir().join(format!("omega-l2-policy-cycle-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("state.json");
    let mut kernel = Kernel::with_bandit_ucb(path);
    kernel.autosave = false;
    kernel.auto_checkpoint_on_patch = false;
    kernel.dump_trajectory = false;
    kernel.set_l2_enabled(true);
    kernel.inner.l2.commit_threshold = 0.0;
    kernel.inner.l2.controller.calm_required = 1;
    kernel.inner.l2.controller.gate_state = crate::l2::control::L2GateState::Active;
    kernel.inner.l2.controller.trust.alpha = 0.2;
    kernel.inner.l2.controller.model_confidence = 1.0;
    kernel.inner.l2.controller.residual = 0.3;
    kernel.inner.l2.controller.residual_ema = 0.3;
    kernel.inner.l2.controller.observations = 4;
    kernel.inner.l2.controller.residual_slope = 0.0;
    kernel.inner.l2.controller.ema_error = 0.0;

    let committed = kernel
        .step("maintain coherent self-model omega dayan")
        .unwrap();
    assert!(
        committed.l2.modulation_committed,
        "rejection={:?} gate={:?} alpha={} beta={} confidence={} residual={} predicted={} retire={}",
        committed.l2.rejection_reason,
        committed.l2.gate_state,
        committed.l2.alpha,
        committed.l2.beta,
        kernel.inner.l2.controller.model_confidence,
        kernel.inner.l2.controller.residual,
        kernel.inner.l2.controller.certificate.predicted_potential,
        kernel.inner.l2.controller.retire_requested,
    );
    assert!(!committed.l2.applied_policy.committed);
    assert_eq!(committed.l2.l2_policy.expert, 1);
    assert!(kernel.inner.l2.awaiting_consequence);

    // Recovery is observed before the next step. L2 waits until that
    // policy acts and its feedback settles before finalizing retirement.
    kernel.observe_l2_feedback(1.0, 0.1, false, 0.3, [0.8, 0.2]);
    kernel.inner.l2.controller.episode_start_residual = 0.6;
    kernel.inner.l2.controller.residual = 0.1;
    kernel.inner.l2.controller.dayan_state = 0.1;
    // The intermediate observation settles the pending commit and allows
    // the already calm controller to retire normally.
    kernel
        .step("settle the next resident feedback cycle")
        .unwrap();
    kernel.observe_l2_feedback(1.0, 0.1, false, 0.3, [0.8, 0.2]);
    assert_eq!(
        kernel.inner.l2.controller.gate_state,
        crate::l2::control::L2GateState::Dormant
    );
    kernel.inner.l2.controller.gate_state = crate::l2::control::L2GateState::Active;
    kernel.inner.l2.controller.retire_requested = true;
    kernel.inner.l2.controller.trust.alpha = 0.0;
    kernel.inner.l2.controller.trust.cooldown_remaining = 3;
    kernel.inner.l2.controller.feedback_settled = false;
    kernel.inner.l2.controller.residual = 0.1;
    kernel.inner.l2.controller.dayan_state = 0.1;
    kernel.inner.l2.controller.episode_start_residual = 0.6;
    // An already queued commit is immutable. Retirement prevents a new
    // proposal, not the execution or feedback attribution of that commit.
    assert!(
        kernel.inner.l2.controller.retire_requested,
        "gate={:?} obs={} residual={} start={} ema={} base={} reward={} reward_base={} calm={} settled={}",
        kernel.inner.l2.controller.gate_state,
        kernel.inner.l2.controller.observations,
        kernel.inner.l2.controller.residual,
        kernel.inner.l2.controller.episode_start_residual,
        kernel.inner.l2.controller.ema_error,
        kernel.inner.l2.controller.baseline_error,
        kernel.inner.l2.controller.ema_reward,
        kernel.inner.l2.controller.baseline_reward,
        kernel.inner.l2.controller.calm_streak,
        kernel.inner.l2.controller.feedback_settled,
    );
    assert_eq!(
        kernel.inner.l2.controller.gate_state,
        crate::l2::control::L2GateState::Active
    );
    let policy = kernel.inner.l2.pending_policy;
    let applied = kernel
        .step("maintain coherent self-model omega dayan")
        .unwrap();
    assert!(!applied.l2.modulation_committed);
    assert_eq!(
        applied.l2.gate_state,
        crate::l2::control::L2GateState::Active
    );
    assert_eq!(applied.l2.applied_policy, policy);
    let logged: crate::types::L2Policy =
        serde_json::from_value(applied.trajectory.actions[0].params["l2_policy"].clone()).unwrap();
    assert_eq!(logged, policy);

    let before = kernel.inner.l2.controller.experts.cumulative_reward[policy.expert];
    kernel.observe_l2_feedback(1.0, 0.1, false, 0.3, [0.8, 0.2]);
    let after = kernel.inner.l2.controller.experts.cumulative_reward[policy.expert];
    assert!(after > before);
    assert_eq!(
        kernel.inner.l2.controller.gate_state,
        crate::l2::control::L2GateState::Dormant
    );
    assert!(!kernel.inner.l2.pending_policy.committed);
    kernel.observe_l2_consequence(0.5, -0.1, 0.0);
    assert_eq!(
        kernel.inner.l2.controller.gate_state,
        crate::l2::control::L2GateState::Dormant
    );
    assert!(!kernel.inner.l2.awaiting_consequence);
    assert!(!kernel.inner.l2.pending_policy.committed);
    assert_eq!(kernel.inner.l2.applied_policy, policy);

    // The resident update consumes that same policy exactly once, even
    // though pending injection has been cleared by consequence settlement.
    let before = kernel.inner.l2.controller.experts.cumulative_reward[policy.expert];
    kernel.observe_l2_feedback(0.0, 0.2, false, -0.3, [0.8, 0.2]);
    assert_eq!(
        kernel.inner.l2.controller.experts.cumulative_reward[policy.expert],
        before * kernel.inner.l2.controller.experts.forgetting
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn harmful_feedback_cancels_pending_without_erasing_applied_consequence() {
    let path = temp_dir().join(format!("omega-l2-safety-cycle-{}.json", crate::new_uuid()));
    let mut kernel = Kernel::with_bandit_ucb(path);
    kernel.autosave = false;
    kernel.auto_checkpoint_on_patch = false;
    kernel.dump_trajectory = false;
    let applied = crate::types::L2Policy {
        prior: [0.8, 0.2],
        beta: 0.4,
        alpha: 0.2,
        committed: true,
        expert: 1,
        gate_state: crate::l2::control::L2GateState::Active,
        ..crate::types::L2Policy::default()
    };
    kernel.inner.l2.applied_policy = applied;
    kernel.inner.l2.pending_policy = crate::types::L2Policy {
        expert: 2,
        ..applied
    };
    kernel.inner.l2.awaiting_consequence = true;
    kernel.inner.l2.controller.retire_requested = true;

    kernel.observe_l2_feedback(0.0, 0.4, true, -0.5, [0.8, 0.2]);
    assert!(!kernel.inner.l2.pending_policy.committed);
    assert_eq!(kernel.inner.l2.applied_policy, applied);
    kernel.observe_l2_consequence(-0.5, 0.2, 0.0);
    assert!(!kernel.inner.l2.awaiting_consequence);
    assert!(kernel.inner.l2.last_consequence_score < 0.0);
    assert_eq!(kernel.inner.l2.applied_policy, applied);
    assert_eq!(
        kernel.inner.l0.decision.snapshot().l2_policy,
        crate::types::L2Policy::default()
    );
    let _ = std::fs::remove_file(kernel.state_path);
}

#[test]
fn bandit_decision_replay_and_restart_are_auditable() {
    let dir = temp_dir().join(format!("omega-bandit-replay-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("state.json");
    let mut kernel = Kernel::with_bandit_ucb(&path);
    kernel.autosave = false;
    kernel.auto_checkpoint_on_patch = false;
    kernel.dump_trajectory = true;
    kernel.inner.l0.decision.observe_with_feedback(
        0,
        1.0,
        crate::types::DecisionFeedback::default(),
    );
    kernel.step("audit local UCB").unwrap();
    kernel.observe_l2_consequence(0.5, 0.0, 0.0);
    let decision = kernel.status().last_l2_decision.expect("UCB explanation");
    assert_eq!(decision.selected_bias, "explore");
    assert!(decision.exploration_bonus >= 0.0);
    kernel.save().unwrap();

    let mut restarted = Kernel::with_bandit_ucb(&path);
    restarted.load().unwrap();
    restarted.observe_l2_consequence(0.5, 0.0, 0.0);
    assert_eq!(
        restarted.inner.l0.decision.snapshot().counts,
        kernel.inner.l0.decision.snapshot().counts
    );
    assert!(restarted.status().last_l2_decision.is_some());
    let replay = restarted.replay_trajectory(1).unwrap();
    let raw = std::fs::read_to_string(path.with_file_name("trajectory.jsonl")).unwrap();
    assert!(!raw.is_empty(), "trajectory was not written: {raw}");
    let replayed = replay.tail[0]
        .l2_decision
        .as_ref()
        .unwrap_or_else(|| panic!("replay UCB missing: {raw}"));
    assert_eq!(replayed.selected_arm, 1);
    assert_eq!(replayed.reason, crate::types::L2DecisionReason::Switched);
    assert_eq!(
        replay.tail[0].l2_applied_policy.expert,
        crate::l2::control::KEEP_L0
    );
    assert!(replay.tail[0]
        .l2_applied_policy
        .expert_probabilities
        .iter()
        .all(|p| *p > 0.0));
    assert!(replay.tail[0].l2_dayan_residual.is_finite());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn trajectory_append_accepts_exact_boundary_and_preserves_history_on_rejection() {
    let dir = temp_dir().join(format!("omega-traj-cap-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("trajectory.jsonl");
    let first = serde_json::json!({"step": 1});
    let second = serde_json::json!({"step": 2});
    let mut first_line = serde_json::to_vec(&first).unwrap();
    first_line.push(b'\n');
    let mut second_line = serde_json::to_vec(&second).unwrap();
    second_line.push(b'\n');
    let limit = first_line.len() as u64;

    append_trajectory_record(&path, &first, limit).unwrap();
    let before = std::fs::read(&path).unwrap();
    assert_eq!(before, first_line);
    let one_byte_over_limit = limit + second_line.len() as u64 - 1;
    assert_eq!(
        before.len() as u64 + second_line.len() as u64,
        one_byte_over_limit + 1
    );
    let error = append_trajectory_record(&path, &second, one_byte_over_limit).unwrap_err();
    assert!(error.to_string().contains("trajectory size limit exceeded"));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let legacy_error = append_trajectory_record(&path, &second, limit - 1).unwrap_err();
    assert!(legacy_error
        .to_string()
        .contains("trajectory size limit exceeded"));
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let replay = replay_trajectory_file(&path, 10).unwrap();
    assert_eq!(replay.rows, 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(any(unix, windows))]
#[test]
fn concurrent_trajectory_appends_do_not_exceed_limit() {
    let dir = temp_dir().join(format!("omega-traj-concurrent-cap-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("trajectory.jsonl");
    let record = serde_json::json!({"step": 1});
    let limit = serde_json::to_vec(&record).unwrap().len() as u64 + 1;
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let path = path.clone();
            let record = record.clone();
            std::thread::spawn(move || append_trajectory_record(&path, &record, limit).is_ok())
        })
        .collect();
    let successes = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .filter(|succeeded| *succeeded)
        .count();
    assert_eq!(successes, 1);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), limit);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn trajectory_size_failure_propagates_through_kernel_step() {
    let dir = temp_dir().join(format!("omega-traj-cap-step-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut kernel = Kernel::with_state_path(dir.join("state.json"));
    kernel.autosave = false;
    kernel.set_trajectory_max_bytes(0);

    let error = kernel
        .step("trajectory cap should fail closed")
        .unwrap_err();
    match error {
        OmegaError::StepCommitIncomplete { stage, .. } => {
            assert!(stage.contains("trajectory size limit exceeded"), "{stage}");
        }
        other => panic!("expected an incomplete commit, got {other:?}"),
    }
    assert!(!dir.join("trajectory.jsonl").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn disabled_trajectory_dump_skips_size_limit() {
    let dir = temp_dir().join(format!("omega-traj-disabled-{}", crate::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut kernel = Kernel::with_state_path(dir.join("state.json"));
    kernel.autosave = false;
    kernel.dump_trajectory = false;
    kernel.set_trajectory_max_bytes(0);

    kernel.step("trajectory disabled").unwrap();
    assert!(!dir.join("trajectory.jsonl").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn replay_trajectory_rejects_oversized_line() {
    let path = temp_dir().join(format!("omega-traj-long-{}.jsonl", crate::new_uuid()));
    std::fs::write(&path, vec![b'x'; 1024 * 1024 + 1]).unwrap();
    let err = replay_trajectory_file(&path, 1).unwrap_err().to_string();
    assert!(err.contains("trajectory replay line exceeds"), "{err}");
    let _ = std::fs::remove_file(path);
}
#[test]
fn replay_trajectory_file_works() {
    let path = temp_dir().join(format!("omega-traj-{}.jsonl", crate::new_uuid()));
    let mut f = std::fs::File::create(&path).unwrap();
    let line1 = serde_json::json!({
        "step": 1,
        "action": "observe",
        "patched": false,
        "avg_err": 0.5,
        "goal": "g"
    });
    let line2 = serde_json::json!({
        "step": 2,
        "action": "stabilize",
        "patched": true,
        "avg_err": 0.3,
        "goal": "g"
    });
    writeln!(f, "{line1}").unwrap();
    writeln!(f, "{line2}").unwrap();
    let sum = replay_trajectory_file(&path, 10).unwrap();
    assert_eq!(sum.rows, 2);
    assert_eq!(sum.patches, 1);
    assert!((sum.first_avg_err.unwrap() - 0.5).abs() < 1e-9);
    assert!((sum.last_avg_err.unwrap() - 0.3).abs() < 1e-9);
    assert_eq!(sum.tail.len(), 2);
    assert!(sum.tail.iter().all(|row| row.l2_decision.is_none()));
    let _ = std::fs::remove_file(&path);
}
