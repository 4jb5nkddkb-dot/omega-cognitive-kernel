//! Host integration test for a bounded container in the no-default-features library build.
//! This observes entry counts only; it does not measure allocated bytes or emulate a target.

use std::collections::BTreeMap;

use omega_cognitive_kernel::{memory::case::CaseMemory, types::Trajectory};

fn trajectory(error: f64) -> Trajectory {
    Trajectory {
        observations: Vec::new(),
        predictions: Vec::new(),
        actions: Vec::new(),
        outcomes: Vec::new(),
        prediction_errors: vec![error],
        meta: BTreeMap::new(),
    }
}

#[test]
fn case_memory_never_exceeds_its_configured_capacity() {
    const CAPACITY: usize = 8;
    let mut memory = CaseMemory::new(CAPACITY);

    for step in 0..(CAPACITY * 5) {
        memory.add(&trajectory(step as f64 / 10.0));
        assert!(memory.len() <= CAPACITY);
    }

    assert_eq!(memory.capacity(), CAPACITY);
    assert_eq!(memory.len(), CAPACITY);
}
