//! Fuzz target for persistence snapshot loading.
//!
//! Exercises the two untrusted on-disk shapes: a bare `KernelSnapshot`
//! JSON document and the fenced envelope (`{fencing_epoch, snapshot}`)
//! written by `FileStateStore`. `FencedFileSnapshot` itself is
//! crate-private, so this target mirrors its serde shape locally while
//! still feeding the real public `KernelSnapshot::from_json` loader,
//! including schema-version migration/rejection.
#![no_main]

use libfuzzer_sys::fuzz_target;
use omega_cognitive_kernel::persist::KernelSnapshot;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct FencedFileSnapshotMirror {
    #[allow(dead_code)]
    fencing_epoch: u64,
    snapshot: KernelSnapshot,
}

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = KernelSnapshot::from_json(text);
    }
    if let Ok(envelope) = serde_json::from_slice::<FencedFileSnapshotMirror>(data) {
        // Loading succeeded structurally; migration must still be safe.
        let _ = envelope.snapshot.migrate();
    }
});
