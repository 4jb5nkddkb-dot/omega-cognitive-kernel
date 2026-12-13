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

/// Python module for omega-cognitive-kernel
#[pymodule]
fn omega_cognitive_kernel_python(m: &Bound<'_, PyModule>) -> PyResult<()> {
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
