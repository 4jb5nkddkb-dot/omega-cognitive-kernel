use std::fmt::Debug;

use omega_cognitive_kernel::api::{ControlDirective, StepTelemetry};
use omega_cognitive_kernel::checkpoint::CheckpointMeta;
use omega_cognitive_kernel::config::{ParameterSpec, PolicySchema};
use omega_cognitive_kernel::persist::{FileStateStore, MemoryStateStore};
use omega_cognitive_kernel::{
    AuditRecord, Kernel, KernelStatus, OmegaError, RunReport, UtcTimestamp,
};

fn assert_debug<T: Debug>() {}
fn assert_send<T: Send>() {}
fn assert_sync<T: Sync>() {}
fn assert_error<T: std::error::Error>() {}

#[test]
fn core_api_trait_contracts_remain_stable() {
    assert_debug::<OmegaError>();
    assert_send::<OmegaError>();
    assert_sync::<OmegaError>();
    assert_error::<OmegaError>();

    // Kernel's event hook is FnMut + Send, not Sync; keep this contract Send-only.
    assert_debug::<Kernel>();
    assert_send::<Kernel>();

    assert_debug::<KernelStatus>();
    assert_send::<KernelStatus>();
    assert_sync::<KernelStatus>();

    assert_debug::<RunReport>();
    assert_send::<RunReport>();
    assert_sync::<RunReport>();

    assert_debug::<PolicySchema>();
    assert_send::<PolicySchema>();
    assert_sync::<PolicySchema>();

    assert_debug::<ParameterSpec>();
    assert_send::<ParameterSpec>();
    assert_sync::<ParameterSpec>();

    assert_debug::<StepTelemetry>();
    assert_send::<StepTelemetry>();
    assert_sync::<StepTelemetry>();

    assert_debug::<ControlDirective>();
    assert_send::<ControlDirective>();
    assert_sync::<ControlDirective>();

    assert_debug::<UtcTimestamp>();
    assert_send::<UtcTimestamp>();
    assert_sync::<UtcTimestamp>();

    assert_debug::<AuditRecord>();
    assert_send::<AuditRecord>();
    assert_sync::<AuditRecord>();

    assert_debug::<CheckpointMeta>();
    assert_send::<CheckpointMeta>();
    assert_sync::<CheckpointMeta>();

    assert_debug::<FileStateStore>();
    assert_send::<FileStateStore>();
    assert_sync::<FileStateStore>();

    assert_debug::<MemoryStateStore>();
    assert_send::<MemoryStateStore>();
    assert_sync::<MemoryStateStore>();
}
