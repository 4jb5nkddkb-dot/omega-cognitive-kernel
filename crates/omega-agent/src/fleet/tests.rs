use super::*;
use omega_core::AutonomyLevel;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicUsize;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!(
        "omega-v80-fleet-{label}-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn job_spec(id: &str, repo: &std::path::Path, priority: FleetJobPriority) -> FleetJobSpec {
    FleetJobSpec {
        job_id: id.into(),
        repo_root: repo.to_path_buf(),
        objective: format!("Fix issue in {id}"),
        test_command: vec!["python3".into(), "-B".into(), "test.py".into()],
        engine: FleetJobEngine::MultiRole,
        autonomy_level: AutonomyLevel::L2BoundedReversible,
        priority,
        max_turns: 6,
        max_tokens: None,
        max_cost_micros: None,
        sandbox_mode: "host".into(),
        max_retries: 1,
    }
}

#[test]
fn fleet_store_persists_atomically_cancels_and_recovers_interrupted_jobs() {
    let root = temp_dir("persist");
    let repo = root.join("repo-a");
    std::fs::create_dir_all(&repo).unwrap();
    let store_path = root.join("fleet.json");

    {
        let store = FleetJobStore::open(&store_path).expect("open store");
        store
            .enqueue(job_spec("j-low", &repo, FleetJobPriority::Low))
            .unwrap();
        store
            .enqueue(job_spec("j-crit", &repo, FleetJobPriority::Critical))
            .unwrap();
        // Simulate a crashed Running job.
        store
            .update_record("j-crit", |r| r.status = FleetJobStatus::Running)
            .unwrap();
        let list = store.list();
        assert_eq!(list[0].spec.job_id, "j-crit");
        assert_eq!(list[1].spec.job_id, "j-low");
        let canceled = store.cancel("j-low", "operator cancel").unwrap();
        assert_eq!(canceled.status, FleetJobStatus::Canceled);
    }

    // Reopen from disk and verify crash recovery requeues once, then fails after max_retries.
    let reopened = FleetJobStore::open(&store_path).expect("reopen");
    assert_eq!(reopened.recover_interrupted_jobs().unwrap(), 1);
    let rec = reopened.get("j-crit").unwrap();
    assert_eq!(rec.status, FleetJobStatus::Queued);
    assert_eq!(rec.retry_count, 1);

    reopened
        .update_record("j-crit", |r| r.status = FleetJobStatus::Running)
        .unwrap();
    assert_eq!(reopened.recover_interrupted_jobs().unwrap(), 1);
    assert_eq!(
        reopened.get("j-crit").unwrap().status,
        FleetJobStatus::Failed
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fleet_scheduler_serializes_same_repo_and_parallelizes_distinct_repos() {
    let root = temp_dir("concurrency");
    let repo_a = root.join("repo-a");
    let repo_b = root.join("repo-b");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();

    let store = Arc::new(FleetJobStore::open(root.join("fleet.json")).unwrap());
    store
        .enqueue(job_spec("a1", &repo_a, FleetJobPriority::High))
        .unwrap();
    store
        .enqueue(job_spec("a2", &repo_a, FleetJobPriority::High))
        .unwrap();
    store
        .enqueue(job_spec("b1", &repo_b, FleetJobPriority::Normal))
        .unwrap();

    let in_flight_per_repo: Arc<Mutex<BTreeMap<PathBuf, usize>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let same_repo_overlap = Arc::new(AtomicBool::new(false));
    let total_in_flight = Arc::new(AtomicUsize::new(0));
    let max_concurrent_seen = Arc::new(AtomicUsize::new(0));

    let map_ref = Arc::clone(&in_flight_per_repo);
    let overlap_ref = Arc::clone(&same_repo_overlap);
    let total_ref = Arc::clone(&total_in_flight);
    let max_ref = Arc::clone(&max_concurrent_seen);

    let exec: FleetJobExecutor = Arc::new(move |job, _hooks| {
        let canon = job.spec.canonical_repo_root()?;
        {
            let mut m = map_ref.lock().unwrap();
            let entry = m.entry(canon.clone()).or_insert(0);
            *entry += 1;
            if *entry > 1 {
                overlap_ref.store(true, Ordering::SeqCst);
            }
        }
        let now_in = total_ref.fetch_add(1, Ordering::SeqCst) + 1;
        max_ref.fetch_max(now_in, Ordering::SeqCst);

        // Hold long enough to expose any same-repo serialization bug (30ms) and allow
        // a second distinct-repo worker to overlap even under heavy CI CPU load (up to 800ms).
        let started = std::time::Instant::now();
        while started.elapsed() < Duration::from_millis(30)
            || (max_ref.load(Ordering::SeqCst) < 2
                && started.elapsed() < Duration::from_millis(800))
        {
            std::thread::sleep(Duration::from_millis(5));
        }

        total_ref.fetch_sub(1, Ordering::SeqCst);
        {
            let mut m = map_ref.lock().unwrap();
            if let Some(c) = m.get_mut(&canon) {
                *c = c.saturating_sub(1);
            }
        }
        Ok(FleetExecutionOutput {
            succeeded: true,
            tokens_used: 150,
            cost_micros: 1_000,
            audit_chain_hash: Some("a".repeat(64)),
            summary: format!("fixed {}", job.spec.job_id),
            error: None,
        })
    });

    let sched = FleetScheduler::new(
        Arc::clone(&store),
        FleetSchedulerConfig {
            max_concurrency: 3,
            ..FleetSchedulerConfig::default()
        },
    );
    let rep = sched.run_pending_batch(Some(exec)).expect("run batch");
    assert!(!same_repo_overlap.load(Ordering::SeqCst));
    assert!(
        max_concurrent_seen.load(Ordering::SeqCst) >= 2,
        "distinct repos should execute concurrently"
    );
    assert_eq!(rep.completed_jobs, 3);
    assert_eq!(rep.failed_jobs, 0);
    assert_eq!(rep.total_tokens_used, 450);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fleet_scheduler_enforces_kill_switch_and_global_token_budget_fail_closed() {
    let root = temp_dir("guards");
    let repo = root.join("repo-guard");
    std::fs::create_dir_all(&repo).unwrap();

    // 1. Global token cap stops subsequent jobs after first job exhausts cap.
    let store = Arc::new(FleetJobStore::open(root.join("budget.json")).unwrap());
    store
        .enqueue(job_spec("j1", &repo, FleetJobPriority::High))
        .unwrap();
    store
        .enqueue(job_spec("j2", &repo, FleetJobPriority::Normal))
        .unwrap();

    let sched = FleetScheduler::new(
        Arc::clone(&store),
        FleetSchedulerConfig {
            max_concurrency: 1,
            max_fleet_tokens: Some(100),
            ..FleetSchedulerConfig::default()
        },
    );
    let exec: FleetJobExecutor = Arc::new(|job, _| {
        Ok(FleetExecutionOutput {
            succeeded: true,
            tokens_used: 120,
            cost_micros: 500,
            audit_chain_hash: None,
            summary: format!("ran {}", job.spec.job_id),
            error: None,
        })
    });
    let rep = sched.run_pending_batch(Some(exec)).unwrap();
    assert_eq!(rep.completed_jobs, 1);
    assert_eq!(rep.blocked_jobs, 1);
    assert_eq!(
        store.get("j2").unwrap().status,
        FleetJobStatus::BlockedByKillSwitch
    );

    // 2. Tripped KillSwitch blocks queued jobs immediately with 0 executions.
    let store2 = Arc::new(FleetJobStore::open(root.join("kill.json")).unwrap());
    store2
        .enqueue(job_spec("k1", &repo, FleetJobPriority::Critical))
        .unwrap();
    let sched2 = FleetScheduler::new(Arc::clone(&store2), FleetSchedulerConfig::default());
    sched2.trip_kill_switch();
    let rep2 = sched2.run_pending_batch(None).unwrap();
    assert_eq!(rep2.executed_jobs, 0);
    assert_eq!(rep2.blocked_jobs, 1);
    assert!(rep2.kill_switch_tripped);

    let _ = std::fs::remove_dir_all(&root);
}
