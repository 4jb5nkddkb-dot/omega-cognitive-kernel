#![cfg(feature = "async")]

use omega_cognitive_kernel::adaptive::{AdaptiveConfig, AdaptiveStateMachine, PolicySnapshot};
use omega_cognitive_kernel::persist::{
    AsyncStateStore, AsyncStateStoreAdapter, AsyncStateStoreFuture, KernelSnapshot,
    MemoryStateStore, StateStore,
};
use omega_cognitive_kernel::OmegaError;
use std::collections::BTreeMap;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

fn snapshot_at_revision(revision: u64, total_steps: u64) -> KernelSnapshot {
    let mut adaptive_state = AdaptiveStateMachine::new(
        AdaptiveConfig::default(),
        PolicySnapshot::new(0, BTreeMap::new()).expect("valid baseline policy"),
    )
    .expect("valid adaptive config")
    .export_state();
    adaptive_state.revision = revision;

    KernelSnapshot {
        total_steps,
        adaptive_state: Some(adaptive_state),
        ..KernelSnapshot::default()
    }
}

fn snapshot_revision(snapshot: &KernelSnapshot) -> u64 {
    snapshot
        .adaptive_state
        .as_ref()
        .map(|state| state.revision)
        .unwrap_or_default()
}

fn result_record(label: &str, result: omega_cognitive_kernel::Result<()>) -> String {
    match result {
        Ok(()) => format!("{label}:ok"),
        Err(error) => format!("{label}:{error}"),
    }
}

fn sync_fenced_sequence(store: &dyn StateStore) -> Vec<String> {
    let mut results = vec![format!(
        "initial-empty:{}",
        store
            .load_snapshot()
            .expect("initial synchronous load")
            .is_none()
    )];
    let first = snapshot_at_revision(1, 10);
    results.push(result_record(
        "first-write",
        store.save_snapshot_fenced(&first, 0, 5),
    ));

    let revision_conflict = snapshot_at_revision(2, 20);
    results.push(result_record(
        "revision-conflict",
        store.save_snapshot_fenced(&revision_conflict, 0, 6),
    ));
    let epoch_conflict = snapshot_at_revision(2, 21);
    results.push(result_record(
        "epoch-conflict",
        store.save_snapshot_fenced(&epoch_conflict, 1, 4),
    ));
    let unconditional = snapshot_at_revision(2, 22);
    results.push(result_record(
        "ordinary-save-after-fencing",
        store.save_snapshot(&unconditional),
    ));

    let retained = store
        .load_snapshot()
        .expect("load after rejected writes")
        .expect("first fenced snapshot remains present");
    results.push(format!(
        "retained-after-rejections:{}:{}",
        snapshot_revision(&retained),
        retained.total_steps
    ));

    let second = snapshot_at_revision(2, 30);
    results.push(result_record(
        "newer-epoch-write",
        store.save_snapshot_fenced(&second, 1, 6),
    ));
    let stale_epoch = snapshot_at_revision(3, 40);
    results.push(result_record(
        "stale-epoch-after-update",
        store.save_snapshot_fenced(&stale_epoch, 2, 5),
    ));
    let final_snapshot = store
        .load_snapshot()
        .expect("final synchronous load")
        .expect("second fenced snapshot remains present");
    results.push(format!(
        "final-state:{}:{}",
        snapshot_revision(&final_snapshot),
        final_snapshot.total_steps
    ));
    results
}

async fn async_fenced_sequence(store: &dyn AsyncStateStore) -> Vec<String> {
    let mut results = vec![format!(
        "initial-empty:{}",
        store
            .load_snapshot()
            .await
            .expect("initial asynchronous load")
            .is_none()
    )];
    let first = snapshot_at_revision(1, 10);
    results.push(result_record(
        "first-write",
        store.save_snapshot_fenced(&first, 0, 5).await,
    ));

    let revision_conflict = snapshot_at_revision(2, 20);
    results.push(result_record(
        "revision-conflict",
        store.save_snapshot_fenced(&revision_conflict, 0, 6).await,
    ));
    let epoch_conflict = snapshot_at_revision(2, 21);
    results.push(result_record(
        "epoch-conflict",
        store.save_snapshot_fenced(&epoch_conflict, 1, 4).await,
    ));
    let unconditional = snapshot_at_revision(2, 22);
    results.push(result_record(
        "ordinary-save-after-fencing",
        store.save_snapshot(&unconditional).await,
    ));

    let retained = store
        .load_snapshot()
        .await
        .expect("load after rejected asynchronous writes")
        .expect("first fenced snapshot remains present");
    results.push(format!(
        "retained-after-rejections:{}:{}",
        snapshot_revision(&retained),
        retained.total_steps
    ));

    let second = snapshot_at_revision(2, 30);
    results.push(result_record(
        "newer-epoch-write",
        store.save_snapshot_fenced(&second, 1, 6).await,
    ));
    let stale_epoch = snapshot_at_revision(3, 40);
    results.push(result_record(
        "stale-epoch-after-update",
        store.save_snapshot_fenced(&stale_epoch, 2, 5).await,
    ));
    let final_snapshot = store
        .load_snapshot()
        .await
        .expect("final asynchronous load")
        .expect("second fenced snapshot remains present");
    results.push(format!(
        "final-state:{}:{}",
        snapshot_revision(&final_snapshot),
        final_snapshot.total_steps
    ));
    results
}

#[derive(Default)]
struct CustomAsyncMemoryStore {
    slot: Mutex<Option<(KernelSnapshot, u64)>>,
}

impl AsyncStateStore for CustomAsyncMemoryStore {
    fn load_snapshot(&self) -> AsyncStateStoreFuture<'_, Option<KernelSnapshot>> {
        Box::pin(async move {
            let slot = self
                .slot
                .lock()
                .map_err(|_| OmegaError::Persist("custom async store lock poisoned".into()))?;
            Ok(slot.as_ref().map(|(snapshot, _)| snapshot.clone()))
        })
    }

    fn save_snapshot<'a>(&'a self, snapshot: &'a KernelSnapshot) -> AsyncStateStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut slot = self
                .slot
                .lock()
                .map_err(|_| OmegaError::Persist("custom async store lock poisoned".into()))?;
            if slot.as_ref().is_some_and(|(_, epoch)| *epoch > 0) {
                return Err(OmegaError::Persist(
                    "unconditional save is disabled for a fenced memory store".into(),
                ));
            }
            *slot = Some((snapshot.clone(), 0));
            Ok(())
        })
    }

    fn save_snapshot_fenced<'a>(
        &'a self,
        snapshot: &'a KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> AsyncStateStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut slot = self
                .slot
                .lock()
                .map_err(|_| OmegaError::Persist("custom async store lock poisoned".into()))?;
            let current_revision = slot
                .as_ref()
                .map(|(snapshot, _)| snapshot_revision(snapshot))
                .unwrap_or_default();
            if current_revision != expected_revision {
                return Err(OmegaError::Persist(format!(
                    "state revision conflict: expected {expected_revision}, found {current_revision}"
                )));
            }
            if let Some((_, current_epoch)) = slot.as_ref() {
                if *current_epoch > fencing_epoch {
                    return Err(OmegaError::Persist(format!(
                        "state fencing conflict: requested epoch {fencing_epoch}, current epoch {current_epoch}"
                    )));
                }
            }
            *slot = Some((snapshot.clone(), fencing_epoch));
            Ok(())
        })
    }
}

struct PlainSyncStore;

impl StateStore for PlainSyncStore {
    fn load_snapshot(&self) -> omega_cognitive_kernel::Result<Option<KernelSnapshot>> {
        Ok(None)
    }

    fn save_snapshot(&self, _snapshot: &KernelSnapshot) -> omega_cognitive_kernel::Result<()> {
        Ok(())
    }
}

struct PlainAsyncStore;

impl AsyncStateStore for PlainAsyncStore {
    fn load_snapshot(&self) -> AsyncStateStoreFuture<'_, Option<KernelSnapshot>> {
        Box::pin(async { Ok(None) })
    }

    fn save_snapshot<'a>(&'a self, _snapshot: &'a KernelSnapshot) -> AsyncStateStoreFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn async_adapter_and_custom_async_store_match_sync_fenced_semantics() {
    let expected = sync_fenced_sequence(&MemoryStateStore::new());
    let adapter = AsyncStateStoreAdapter::new(MemoryStateStore::new());
    assert_eq!(async_fenced_sequence(&adapter).await, expected);

    let custom = CustomAsyncMemoryStore::default();
    assert_eq!(async_fenced_sequence(&custom).await, expected);
}

#[tokio::test]
async fn async_default_fenced_failure_matches_sync_default() {
    let snapshot = snapshot_at_revision(1, 1);
    let sync_error = PlainSyncStore
        .save_snapshot_fenced(&snapshot, 0, 1)
        .expect_err("plain synchronous stores must reject fenced writes");
    let async_error = PlainAsyncStore
        .save_snapshot_fenced(&snapshot, 0, 1)
        .await
        .expect_err("plain asynchronous stores must reject fenced writes");

    assert!(matches!(sync_error, OmegaError::Persist(_)));
    assert!(matches!(async_error, OmegaError::Persist(_)));
    assert_eq!(
        sync_error.to_string(),
        async_error.to_string(),
        "sync and async defaults must expose the same fail-closed error"
    );
}

struct BlockingStateStore {
    started: Arc<Notify>,
    started_sync: Mutex<Option<mpsc::Sender<()>>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl StateStore for BlockingStateStore {
    fn load_snapshot(&self) -> omega_cognitive_kernel::Result<Option<KernelSnapshot>> {
        if let Some(started) = self
            .started_sync
            .lock()
            .map_err(|_| OmegaError::Persist("start signal lock poisoned".into()))?
            .take()
        {
            let _ = started.send(());
        }
        self.started.notify_one();
        self.release
            .lock()
            .map_err(|_| OmegaError::Persist("release lock poisoned".into()))?
            .recv()
            .map_err(|error| OmegaError::Persist(format!("blocking fixture release: {error}")))?;
        Ok(None)
    }

    fn save_snapshot(&self, _snapshot: &KernelSnapshot) -> omega_cognitive_kernel::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn adapter_runs_sync_store_calls_on_tokio_blocking_pool() {
    let started = Arc::new(Notify::new());
    let (started_sync_tx, started_sync_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (allow_release_tx, allow_release_rx) = mpsc::channel();
    let watchdog_fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watchdog_flag = Arc::clone(&watchdog_fired);
    let watchdog = std::thread::spawn(move || {
        let _ = started_sync_rx.recv_timeout(Duration::from_secs(2));
        if allow_release_rx
            .recv_timeout(Duration::from_secs(2))
            .is_err()
        {
            watchdog_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let _ = release_tx.send(());
    });

    let store = BlockingStateStore {
        started: Arc::clone(&started),
        started_sync: Mutex::new(Some(started_sync_tx)),
        release: Mutex::new(release_rx),
    };
    let adapter = AsyncStateStoreAdapter::new(store);
    let operation = tokio::spawn(async move { adapter.load_snapshot().await });

    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("synchronous load should start");
    assert!(
        !watchdog_fired.load(std::sync::atomic::Ordering::SeqCst),
        "the async worker blocked until the watchdog released the synchronous store"
    );

    let (progress_tx, progress_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let _ = progress_tx.send(());
    });
    tokio::time::timeout(Duration::from_secs(1), progress_rx)
        .await
        .expect("async runtime should continue scheduling while sync I/O is blocked")
        .expect("progress signal should be delivered");

    let _ = allow_release_tx.send(());
    assert!(operation
        .await
        .expect("adapter task should not panic")
        .expect("blocking store load should succeed")
        .is_none());
    watchdog.join().expect("watchdog thread should exit");
}
