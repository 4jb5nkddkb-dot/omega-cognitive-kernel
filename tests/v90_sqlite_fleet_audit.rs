//! Integration tests for `v9.0` [`SqliteFleetAuditStore`] (requires `--features sqlite` or `sqlite-bundled`).

#![cfg(feature = "sqlite")]

use omega_cognitive_kernel::agent::{
    CrossRepoMemoryGraph, EpisodeGraphInput, FleetAuditEventKind, FleetJobEngine, FleetJobPriority,
    FleetJobSpec, FleetJobStore,
};
use omega_cognitive_kernel::persist::SqliteFleetAuditStore;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn sqlite_fleet_audit_store_persists_jobs_verifies_sha256_chain_and_stores_memory_graph() {
    let root = temp_dir("omega-v90-sqlite-fleet");
    let db_path = root.join("fleet_audit.db");
    let repo_dir = root.join("demo-repo");
    fs::create_dir_all(repo_dir.join(".git")).unwrap();

    let store = SqliteFleetAuditStore::open(&db_path).expect("open sqlite fleet store");

    // 1. Persist a FleetJobRecord and query it back by id and status.
    let job_store = FleetJobStore::open(root.join("jobs.json")).expect("open job store");
    let rec = job_store
        .enqueue(FleetJobSpec {
            job_id: "sql-job-1".into(),
            repo_root: repo_dir.clone(),
            objective: "Verify SQLite persistence".into(),
            test_command: vec!["cargo".into(), "test".into()],
            priority: FleetJobPriority::High,
            engine: FleetJobEngine::React,
            autonomy_level: omega_cognitive_kernel::contracts::AutonomyLevel::L2BoundedReversible,
            max_turns: 8,
            max_tokens: Some(50_000),
            max_cost_micros: Some(1_000_000),
            sandbox_mode: "auto".into(),
            max_retries: 1,
        })
        .expect("enqueue");
    store.upsert_job(&rec).expect("upsert job");
    let loaded = store
        .get_job("sql-job-1")
        .expect("get job")
        .expect("job present");
    assert_eq!(loaded.spec.job_id, "sql-job-1");
    assert_eq!(store.list_jobs(Some("queued"), 10).unwrap().len(), 1);

    // 2. Append SHA-256 hash-chained audit events and verify integrity across reopen.
    let e1 = store
        .append_audit_event(
            FleetAuditEventKind::JobEnqueued,
            Some("sql-job-1".into()),
            Some("demo-repo".into()),
            "operator-cli",
            "Enqueued high priority job",
        )
        .expect("append e1");
    let e2 = store
        .append_audit_event(
            FleetAuditEventKind::KillSwitchTripped,
            None,
            None,
            "control-tower",
            "Emergency operator halt",
        )
        .expect("append e2");
    assert_eq!(e1.seq, 1);
    assert_eq!(e2.seq, 2);
    assert_eq!(e2.prev_hash, e1.entry_hash);
    assert_eq!(store.verify_audit_chain().expect("chain intact"), 2);

    // 3. Persist & reload CrossRepoMemoryGraph snapshot.
    let mut graph = CrossRepoMemoryGraph::new();
    graph
        .record_episode(EpisodeGraphInput {
            episode_id: Some("ep-sql-1".into()),
            repo_id: "demo-repo".into(),
            objective: "Fix sqlite lock retry".into(),
            succeeded: true,
            summary: "Set busy_timeout to 5s".into(),
            patterns: vec!["SQLITE_BUSY".into()],
            fix_recipe: Some("Configure busy_timeout and WAL journal_mode".into()),
            files_touched: vec!["src/persist/fleet_sqlite.rs".into()],
            tags: vec!["rust".into(), "sqlite".into()],
            timestamp_epoch_secs: Some(1_700_000_500),
        })
        .expect("record episode");
    store.save_memory_graph(&graph).expect("save graph");
    drop(store);

    // Reopen from disk and verify everything persisted cleanly.
    let reopened = SqliteFleetAuditStore::open(&db_path).expect("reopen sqlite fleet store");
    assert_eq!(reopened.verify_audit_chain().expect("reopened chain"), 2);
    assert_eq!(reopened.list_audit_events(1, 10).unwrap().len(), 1);
    let reloaded_graph = reopened.load_memory_graph().expect("load graph");
    assert_eq!(reloaded_graph.stats().episodes, 1);
    assert_eq!(reloaded_graph.stats().fix_recipes, 1);

    let _ = fs::remove_dir_all(&root);
}
