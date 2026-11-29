use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use omega_cognitive_kernel::{Kernel, KernelMetricsSnapshot};

fn temporary_directory() -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after the Unix epoch")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "omega-metrics-observability-{}-{timestamp}",
        std::process::id()
    ));
    fs::create_dir_all(&path).expect("temporary test directory should be created");
    path
}

#[test]
fn metrics_snapshot_is_serializable_and_reflects_live_kernel_state() {
    let directory = temporary_directory();
    let mut kernel = Kernel::with_state_path(directory.join("state.json"));

    let initial = kernel.metrics_snapshot();
    assert_eq!(initial.steps_total, 0);
    assert_eq!(initial.cases_in_memory, 0);
    assert_eq!(initial.case_memory_capacity, 256);
    assert_eq!(initial.strategies_in_memory, 0);

    let report = kernel
        .run("metrics observability integration test", 3)
        .expect("kernel run should complete");
    let metrics: KernelMetricsSnapshot = kernel.metrics_snapshot();

    assert_eq!(metrics.steps_total, 3);
    assert_eq!(metrics.cases_in_memory, 3);
    assert!(metrics.strategies_in_memory > 0);
    assert_eq!(metrics.steps_total, report.steps);
    assert_eq!(metrics, kernel.metrics_snapshot());
    assert!(metrics.average_prediction_error.is_finite());
    assert!(metrics.adaptation_score.is_finite());

    let serialized = serde_json::to_string(&metrics).expect("metrics should serialize as JSON");
    assert!(!serialized.contains("metrics observability integration test"));
    assert!(!serialized.contains(directory.to_str().expect("path should be UTF-8")));

    drop(kernel);
    fs::remove_dir_all(directory).expect("temporary test files should be removed");
}

#[test]
fn metrics_snapshot_does_not_advance_case_memory_sampling_or_change_state() {
    let directory = temporary_directory();
    let mut kernel = Kernel::with_state_path(directory.join("state.json"));
    kernel
        .run("read-only metrics regression", 4)
        .expect("kernel run should complete");

    let before = serde_json::to_value(kernel.snapshot()).expect("snapshot should serialize");
    let sample_counter_before = kernel.snapshot().case_sample_counter;

    let _metrics = kernel.metrics_snapshot();

    let after = serde_json::to_value(kernel.snapshot()).expect("snapshot should serialize");
    let sample_counter_after = kernel.snapshot().case_sample_counter;
    assert_eq!(sample_counter_before, sample_counter_after);
    assert_eq!(before, after);

    drop(kernel);
    fs::remove_dir_all(directory).expect("temporary test files should be removed");
}
