//! Minimal task environment: nonstationary 2-armed bandit and L2/closed-loop benchmarks.
//! External reward is written back into strategy memory so the task loop is closed.

mod bandit;
mod benchmarks;
mod closed_loop_bench;
mod stats;
mod types;

pub use bandit::{run_bandit_task, run_bandit_task_seeded};
pub use benchmarks::{
    run_l1_l2_factorial_benchmark, run_l2_benchmark, run_l2_benchmark_scenario,
    run_l2_benchmark_scenario_with_gate, run_l2_gain_matrix,
};
pub use closed_loop_bench::{
    run_closed_loop_comparison_benchmark, ClosedLoopComparisonReport, ClosedLoopComparisonRow,
};
pub use types::{
    BanditReport, CorrelationDiagnostic, FactorialArm, FactorialBenchmarkReport, FactorialEffect,
    FactorialRun, L2BenchmarkAggregate, L2BenchmarkReport, L2DiagnosticSample,
    L2ExperimentSettings, L2ExpertMetrics, L2GainAssessment, L2GainMatrixReport,
    L2GainScenarioAssessment, L2GainSeedSet, L2PairedRun, L2PipelineDiagnostics,
    L2SignalDiagnostics, PairedMeanDifference, L2_GAIN_DEFAULT_EPISODES, L2_GAIN_DEFAULT_RUNS,
    L2_GAIN_DEFAULT_STEPS, L2_GAIN_DISCOVERY_SEED, L2_GAIN_SCENARIOS, L2_GAIN_VALIDATION_SEED,
};

#[cfg(test)]
use crate::api::Kernel;
#[cfg(test)]
use alloc::collections::BTreeMap;
#[cfg(test)]
#[allow(unused_imports)]
use bandit::{arm_for_action, run_bandit_task_seeded_scenario, Rng};
#[cfg(test)]
#[allow(unused_imports)]
use stats::{
    aggregate, assess_gain_scenario, assess_l2_gain_matrix, bootstrap_difference, correlation,
    factorial_differences, factorial_effects, gain_conclusion, mean, paired_difference, pearson,
    ranks, signal_diagnostics,
};

#[cfg(test)]
#[path = "../task_tests.rs"]
mod tests;
