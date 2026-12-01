//! Runs the preregistered Adaptive Kernel Protocol v1 Phase 3 paired
//! `Shadow` vs `Active` controlled evaluation and prints deterministic JSON.

use omega_cognitive_kernel::adaptive::run_adaptive_v1_preregistered_eval;

fn main() {
    let report = run_adaptive_v1_preregistered_eval();
    let json = serde_json::to_string_pretty(&report).expect("serialize eval report");
    println!("{json}");
}
