use pyo3::prelude::*;

mod adaptive;
mod agent_v10;
mod agent_v6;
mod agent_v7;
mod agent_v8;
mod agent_v9;
mod audit;
mod checkpoint;
mod dual_brain;
mod error;
mod kernel;
mod runtime;
mod types;

use adaptive::{AdaptiveGuard, AdaptiveSession, AttributionTracker, ScopedAdaptiveGuard};
use agent_v10::AgentRuntimeV10;
use agent_v6::AgentRuntimeV6;
use agent_v7::AgentRuntimeV7;
use agent_v8::AgentRuntimeV8;
use agent_v9::AgentRuntimeV9;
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
    dict.set_item(
        "mcp_sandbox_gateway_version",
        manifest.mcp_sandbox_gateway_version,
    )?;
    dict.set_item("akashic_ledger_version", manifest.akashic_ledger_version)?;
    dict.set_item("alaya_macro_version", manifest.alaya_macro_version)?;
    dict.set_item("core_surface_version", manifest.core_surface_version)?;
    dict.set_item("snapshot_schema_version", manifest.snapshot_schema_version)?;
    dict.set_item("weights_payload_version", manifest.weights_payload_version)?;
    Ok(dict.unbind())
}

/// Returns the frozen `v6.0` Bounded Autonomous Agent contract manifest as a dictionary.
#[pyfunction]
fn v6_contract_manifest(py: Python<'_>) -> PyResult<Py<pyo3::types::PyDict>> {
    let manifest = omega_cognitive_kernel::contracts::V6ContractManifest::current();
    let dict = pyo3::types::PyDict::new(py);
    dict.set_item("series", manifest.series)?;
    dict.set_item("policy_version", manifest.policy_version)?;
    dict.set_item(
        "mcp_sandbox_gateway_version",
        manifest.mcp_sandbox_gateway_version,
    )?;
    dict.set_item("akashic_ledger_version", manifest.akashic_ledger_version)?;
    dict.set_item("core_surface_version", manifest.core_surface_version)?;
    dict.set_item(
        "autonomy_contract_version",
        manifest.autonomy_contract_version,
    )?;
    dict.set_item(
        "default_autonomy_level",
        manifest.default_autonomy_level.as_str(),
    )?;
    dict.set_item(
        "plan_graph_contract_version",
        manifest.plan_graph_contract_version,
    )?;
    dict.set_item(
        "reasoning_router_version",
        manifest.reasoning_router_version,
    )?;
    dict.set_item(
        "world_state_contract_version",
        manifest.world_state_contract_version,
    )?;
    dict.set_item("skill_schema_version", manifest.skill_schema_version)?;
    dict.set_item(
        "tool_orchestrator_version",
        manifest.tool_orchestrator_version,
    )?;
    dict.set_item(
        "workspace_layout_version",
        manifest.workspace_layout_version,
    )?;
    dict.set_item("snapshot_schema_version", manifest.snapshot_schema_version)?;
    dict.set_item("weights_payload_version", manifest.weights_payload_version)?;
    Ok(dict.unbind())
}

/// Python module for omega-cognitive-kernel
#[pymodule]
fn omega_cognitive_kernel_python(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(v5_contract_manifest, m)?)?;
    m.add_function(wrap_pyfunction!(v6_contract_manifest, m)?)?;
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
    m.add_class::<AgentRuntimeV6>()?;
    m.add_class::<AgentRuntimeV7>()?;
    m.add_class::<AgentRuntimeV8>()?;
    m.add_class::<AgentRuntimeV9>()?;
    m.add_class::<AgentRuntimeV10>()?;
    Ok(())
}
