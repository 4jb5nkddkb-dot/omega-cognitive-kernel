use pyo3::prelude::*;

mod adaptive;
mod audit;
mod checkpoint;
mod dual_brain;
mod error;
mod kernel;
mod runtime;
mod types;

use adaptive::{AdaptiveGuard, AdaptiveSession, AttributionTracker, ScopedAdaptiveGuard};
use audit::AuditLog;
use checkpoint::CheckpointStore;
use dual_brain::DualBrainController;
use kernel::{ClosedLoopSession, Kernel};
use runtime::RuntimeController;
use types::KernelMetricsSnapshot;

/// Returns the frozen `v5.0` compatibility contract manifest as a dictionary.
#[pyfunction]
fn v5_contract_manifest(py: Python<'_>) -> PyResult<Py<pyo3::types::PyDict>> {
    let manifest = omega_cognitive_kernel::contracts::V5ContractManifest::current();
    let dict = pyo3::types::PyDict::new(py);
    dict.set_item("series", manifest.series)?;
    dict.set_item("policy_version", manifest.policy_version)?;
    dict.set_item("mcp_sandbox_gateway_version", manifest.mcp_sandbox_gateway_version)?;
    dict.set_item("akashic_ledger_version", manifest.akashic_ledger_version)?;
    dict.set_item("alaya_macro_version", manifest.alaya_macro_version)?;
    dict.set_item("core_surface_version", manifest.core_surface_version)?;
    dict.set_item("snapshot_schema_version", manifest.snapshot_schema_version)?;
    dict.set_item("weights_payload_version", manifest.weights_payload_version)?;
    Ok(dict.unbind())
}

/// Python module for omega-cognitive-kernel
#[pymodule]
fn omega_cognitive_kernel_python(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(v5_contract_manifest, m)?)?;
    m.add_class::<Kernel>()?;
    m.add_class::<ClosedLoopSession>()?;
    m.add_class::<AdaptiveSession>()?;
    m.add_class::<AdaptiveGuard>()?;
    m.add_class::<ScopedAdaptiveGuard>()?;
    m.add_class::<AttributionTracker>()?;
    m.add_class::<KernelMetricsSnapshot>()?;
    m.add_class::<AuditLog>()?;
    m.add_class::<CheckpointStore>()?;
    m.add_class::<RuntimeController>()?;
    m.add_class::<DualBrainController>()?;
    Ok(())
}
