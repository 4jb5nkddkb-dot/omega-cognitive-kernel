use omega_cognitive_kernel::api::{
    ClosedLoopKernel, ClosedLoopSession, DefaultKernel, StepTelemetry,
};
use omega_cognitive_kernel::config::{
    KernelConfig, LoopPreset, ParameterSpec, PatchDirection, PolicySchema,
};
use omega_cognitive_kernel::l0::decision::ConstrainedDecisionMaker;
use omega_cognitive_kernel::l0::executor::SandboxedExecutor;
use omega_cognitive_kernel::l0::observer::MultiModalObserver;
use omega_cognitive_kernel::l0::predictor::ModelBasedPredictor;
use omega_cognitive_kernel::l0::L0WorldLayer;
use omega_cognitive_kernel::l1::learner::Learner;
use omega_cognitive_kernel::l1::{L1CognitiveLayer, L1SpectralReflector};
use omega_cognitive_kernel::l2::spectral_gate::{L2Config as SpectralGateConfig, L2State};
use omega_cognitive_kernel::l2::L2MetaLayer;
use omega_cognitive_kernel::memory::MemoryFacade;
use omega_cognitive_kernel::orchestrator::OmegaOrchestrator;
use omega_cognitive_kernel::persist::{KernelSnapshot, MemoryStateStore, StateStore};
use omega_cognitive_kernel::safety;
use std::error::Error;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const WARMUP_ROUNDS: usize = 3;
const SAMPLES: usize = 21;
const ITERATIONS_PER_SAMPLE: usize = 16;

type BenchResult<T> = Result<T, Box<dyn Error>>;
type BenchOrchestrator = OmegaOrchestrator<
    MultiModalObserver,
    ModelBasedPredictor,
    ConstrainedDecisionMaker,
    SandboxedExecutor,
>;

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new() -> io::Result<Self> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("omega-core-bench-{}-{nonce}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("core_bench failed: {error}");
        std::process::exit(1);
    }
}

fn run() -> BenchResult<()> {
    let mut json_output = false;
    for argument in std::env::args().skip(1) {
        if argument == "--json" {
            json_output = true;
        } else if argument != "--bench" {
            return Err(Box::new(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unknown argument: {argument}"),
            )));
        }
    }

    let mut results = Vec::new();

    for window_size in [8_usize, 32, 128] {
        let reflector = L1SpectralReflector::new(window_size, 1e-4, 2);
        let signal = spectral_signal(window_size);
        results.push(run_case(
            &format!("l1.reflect_and_patch.window_{window_size}"),
            || {
                std::hint::black_box(reflector.reflect_and_patch(std::hint::black_box(&signal)));
                Ok(())
            },
        )?);
    }

    let reflector = L1SpectralReflector::new(16, 1e-4, 1);
    let stable_signal = vec![0.5; 16];
    let anomaly_signal: Vec<f64> = (0..16)
        .map(|index| 0.5 + 0.6 * index as f64 / 15.0)
        .collect();

    let mut stable_gate = new_gate();
    std::hint::black_box(stable_gate.step(&reflector, &stable_signal));
    results.push(run_case("l2.gate.stable", || {
        std::hint::black_box(stable_gate.step(&reflector, &stable_signal));
        Ok(())
    })?);

    verify_gate_transition(&reflector, &stable_signal, &anomaly_signal)?;
    let mut switching_gate = new_gate();
    std::hint::black_box(switching_gate.step(&reflector, &stable_signal));
    results.push(run_case("l2.gate.anomaly_and_return_to_stable", || {
        let activated = switching_gate.step(&reflector, &anomaly_signal);
        for _ in 0..3 {
            std::hint::black_box(switching_gate.step(&reflector, &stable_signal));
        }
        std::hint::black_box(activated);
        Ok(())
    })?);

    let mut orchestrator = new_orchestrator();
    results.push(run_case("orchestrator.run_once", || {
        std::hint::black_box(orchestrator.run_once("core microbenchmark step")?);
        Ok(())
    })?);

    let internal_config = KernelConfig::default().with_loop_preset(LoopPreset::FullKernel);
    let mut internal_session =
        ClosedLoopSession::from_kernel(DefaultKernel::new(), &internal_config);
    results.push(run_case("closed_loop.session_step_internal", || {
        std::hint::black_box(internal_session.step_internal()?);
        Ok(())
    })?);

    let scratch = ScratchDir::new()?;
    let mut external_config = KernelConfig::default()
        .with_loop_preset(LoopPreset::HotPatcher)
        .with_policy_schema(multi_parameter_schema());
    external_config.min_steps_between_patches = 0;
    let state_path = scratch.0.join("external-session-state.json");
    let mut external_kernel = DefaultKernel::with_state_path(state_path);
    external_kernel.set_autosave(false);
    external_kernel.set_auto_checkpoint_on_patch(false);
    external_kernel.set_dump_trajectory(false);
    let mut external_session = ClosedLoopSession::from_kernel(external_kernel, &external_config);
    let first_update = external_session.step_external(telemetry(1))?;
    let update_count = first_update
        .rule_patch
        .as_ref()
        .map_or(0, |patch| patch.param_updates.len());
    if update_count != 3 {
        return Err(Box::new(io::Error::other(format!(
            "expected 3 PolicySchema updates, received {update_count}"
        ))));
    }
    let mut next_step_id = 2_u64;
    results.push(run_case(
        "closed_loop.policy_schema_three_parameter_update",
        || {
            let directive = external_session.step_external(telemetry(next_step_id))?;
            next_step_id = next_step_id.saturating_add(1);
            std::hint::black_box(directive);
            Ok(())
        },
    )?);

    let snapshot = KernelSnapshot {
        total_steps: 128,
        biases: std::collections::BTreeMap::from([(String::from("self_ref"), 0.31)]),
        constraints: std::collections::BTreeMap::from([(String::from("max_risk"), 0.65)]),
        ..KernelSnapshot::default()
    };
    let memory_store = MemoryStateStore::new();
    results.push(run_case(
        "persistence.snapshot_json_and_memory_store_round_trip",
        || {
            let encoded = snapshot.to_json()?;
            let decoded = KernelSnapshot::from_json(std::hint::black_box(&encoded))?;
            memory_store.save_snapshot(std::hint::black_box(&decoded))?;
            let loaded = memory_store
                .load_snapshot()?
                .ok_or_else(|| io::Error::other("memory store returned no snapshot"))?;
            std::hint::black_box((encoded.len(), loaded.total_steps));
            Ok(())
        },
    )?);

    let output = serde_json::json!({
        "benchmark": "omega_core_microbench",
        "method": {
            "warmup_rounds": WARMUP_ROUNDS,
            "samples": SAMPLES,
            "iterations_per_sample": ITERATIONS_PER_SAMPLE,
            "measured_iterations_per_case": SAMPLES * ITERATIONS_PER_SAMPLE,
            "time_unit": "ns/op",
            "percentiles": "sample mean latency per operation"
        },
        "results": results
    });

    if json_output {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        println!("Omega core microbench (warmup: {WARMUP_ROUNDS} rounds; {SAMPLES} samples x {ITERATIONS_PER_SAMPLE} iterations)");
        for result in output["results"].as_array().into_iter().flatten() {
            println!(
                "{:<58} avg {:>10.1} ns/op  p50 {:>10.1}  p95 {:>10.1}  {:>12.1} ops/s",
                result["name"].as_str().unwrap_or("unknown"),
                result["average_ns_per_op"].as_f64().unwrap_or_default(),
                result["p50_ns_per_op"].as_f64().unwrap_or_default(),
                result["p95_ns_per_op"].as_f64().unwrap_or_default(),
                result["throughput_ops_per_sec"]
                    .as_f64()
                    .unwrap_or_default(),
            );
        }
    }

    drop(scratch);
    Ok(())
}

fn run_case<F>(name: &str, mut operation: F) -> BenchResult<serde_json::Value>
where
    F: FnMut() -> BenchResult<()>,
{
    for _ in 0..WARMUP_ROUNDS {
        for _ in 0..ITERATIONS_PER_SAMPLE {
            operation()?;
        }
    }

    let mut sample_ns_per_op = Vec::with_capacity(SAMPLES);
    let mut total_elapsed_ns = 0_u128;
    for _ in 0..SAMPLES {
        let start = Instant::now();
        for _ in 0..ITERATIONS_PER_SAMPLE {
            operation()?;
        }
        let elapsed_ns = start.elapsed().as_nanos();
        total_elapsed_ns = total_elapsed_ns.saturating_add(elapsed_ns);
        sample_ns_per_op.push(elapsed_ns as f64 / ITERATIONS_PER_SAMPLE as f64);
    }

    sample_ns_per_op.sort_by(f64::total_cmp);
    let measured_iterations = SAMPLES * ITERATIONS_PER_SAMPLE;
    let average_ns_per_op = total_elapsed_ns as f64 / measured_iterations as f64;
    let elapsed_seconds = (total_elapsed_ns as f64 / 1_000_000_000.0).max(f64::MIN_POSITIVE);
    let throughput_ops_per_sec = measured_iterations as f64 / elapsed_seconds;

    Ok(serde_json::json!({
        "name": name,
        "average_ns_per_op": average_ns_per_op,
        "p50_ns_per_op": percentile(&sample_ns_per_op, 0.50),
        "p95_ns_per_op": percentile(&sample_ns_per_op, 0.95),
        "throughput_ops_per_sec": throughput_ops_per_sec,
        "iterations": measured_iterations
    }))
}

fn percentile(sorted_values: &[f64], percentile: f64) -> f64 {
    if sorted_values.is_empty() {
        return 0.0;
    }
    let index = ((sorted_values.len() as f64 * percentile).ceil() as usize)
        .saturating_sub(1)
        .min(sorted_values.len() - 1);
    sorted_values[index]
}

fn spectral_signal(window_size: usize) -> Vec<f64> {
    (0..window_size)
        .map(|index| {
            let position = index as f64;
            0.7 + (position * 0.37).sin() * 0.16 + (position * 0.11).cos() * 0.05
        })
        .collect()
}

fn new_gate() -> omega_cognitive_kernel::L2CognitiveGate {
    let mut config = SpectralGateConfig::with_window(16);
    config.enter_dc_drift = 0.1;
    config.exit_dc_drift = 0.05;
    config.enter_lf_ratio = 0.5;
    config.dormant_confirm_steps = 3;
    omega_cognitive_kernel::L2CognitiveGate::new(config)
}

fn verify_gate_transition(
    reflector: &L1SpectralReflector,
    stable_signal: &[f64],
    anomaly_signal: &[f64],
) -> BenchResult<()> {
    let mut gate = new_gate();
    let initial = gate.step(reflector, stable_signal);
    if initial.state != L2State::Dormant {
        return Err(Box::new(io::Error::other(
            "L2 gate did not initialize in the dormant state",
        )));
    }
    let activated = gate.step(reflector, anomaly_signal);
    if activated.state != L2State::Active {
        return Err(Box::new(io::Error::other(
            "L2 gate did not activate on the anomaly fixture",
        )));
    }
    let mut returned = activated;
    for _ in 0..3 {
        returned = gate.step(reflector, stable_signal);
    }
    if returned.state != L2State::Dormant {
        return Err(Box::new(io::Error::other(
            "L2 gate did not return to dormant after stable confirmations",
        )));
    }
    Ok(())
}

fn new_orchestrator() -> BenchOrchestrator {
    let l0 = L0WorldLayer {
        observer: MultiModalObserver::new(),
        predictor: ModelBasedPredictor,
        decision: ConstrainedDecisionMaker,
        executor: SandboxedExecutor::new([
            String::from("noop"),
            String::from("observe"),
            String::from("explore"),
            String::from("exploit"),
            String::from("stabilize"),
        ]),
        memory: MemoryFacade::new(),
        learner: Learner::default(),
    };
    OmegaOrchestrator {
        l0,
        l1: L1CognitiveLayer::new(),
        l2: L2MetaLayer::new(),
        biases: std::collections::BTreeMap::new(),
        constraints: safety::default_constraints(),
        total_steps: 0,
    }
}

fn multi_parameter_schema() -> PolicySchema {
    PolicySchema {
        params: vec![
            ParameterSpec {
                name: String::from("temperature"),
                min: 0.1,
                max: 0.9,
                initial: 0.7,
                max_step: 0.1,
                direction: PatchDirection::DecreaseOnError,
            },
            ParameterSpec {
                name: String::from("max_concurrency"),
                min: 1.0,
                max: 100.0,
                initial: 12.0,
                max_step: 4.0,
                direction: PatchDirection::IncreaseOnError,
            },
            ParameterSpec {
                name: String::from("timeout_ms"),
                min: 100.0,
                max: 5_000.0,
                initial: 1_000.0,
                max_step: 250.0,
                direction: PatchDirection::DecreaseOnError,
            },
        ],
    }
}

fn telemetry(step_id: u64) -> StepTelemetry {
    StepTelemetry {
        step_id,
        prediction_error: 0.75,
        observed_risk: 0.2,
        signal_window: vec![0.75],
        last_outcome: None,
    }
}
