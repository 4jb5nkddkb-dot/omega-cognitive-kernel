//! Runtime-level smoke test for the wasm32-wasi library surface.
//! Build with:
//! cargo build --example wasm_runtime_smoke --no-default-features --features std --target wasm32-wasip1

use omega_cognitive_kernel::Kernel;

fn main() {
    let mut source = Kernel::with_state_path("/tmp/omega-wasm-runtime-source.json");
    source.set_autosave(false);
    source.set_dump_trajectory(false);
    source.set_auto_checkpoint_on_patch(false);

    for _ in 0..4 {
        source
            .step("maintain coherent self-model omega dayan")
            .expect("source step should execute under WASI");
    }
    let source_steps = source.status().total_steps;
    let snapshot = source
        .snapshot_json()
        .expect("snapshot serialization should work under WASI");

    let mut restored = Kernel::with_state_path("/tmp/omega-wasm-runtime-restored.json");
    restored.set_autosave(false);
    restored.set_dump_trajectory(false);
    restored.set_auto_checkpoint_on_patch(false);
    restored
        .apply_snapshot_json(&snapshot)
        .expect("snapshot restore should work under WASI");
    assert_eq!(restored.status().total_steps, source_steps);

    restored
        .step("continue after wasm hot restore")
        .expect("restored kernel should continue under WASI");
    assert_eq!(restored.status().total_steps, source_steps + 1);

    println!(
        "wasm-runtime-smoke: ok steps_before={} steps_after={} snapshot_bytes={}",
        source_steps,
        restored.status().total_steps,
        snapshot.len()
    );
}
