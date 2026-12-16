//! Optional `computer-use` runner, structured targets (DOM sandbox + allowlisted CLI),
//! fail-closed file kill switch, and append-only JSONL step trace (`v3.3.0` Phase 2).

/// Ubuntu AT-SPI accessibility tree and bounded window-region visual fallback adapter (`v3.4.0` Phase 2).
#[path = "../computer_use_desktop.rs"]
pub mod desktop;

pub use desktop::{
    AtSpiNode, AtSpiWindowTree, InMemoryAtSpiBackend, InMemoryVisionFallback, LocalVisionFallback,
    UbuntuDesktopBackend, UbuntuDesktopTarget, WindowRegion,
};

/// Live browser CDP/Playwright bridge, Ubuntu AT-SPI subprocess backend, and local Ollama preset (`v4.1.0` Phase 2).
#[path = "../computer_use_live.rs"]
pub mod live;

pub use live::{
    validate_http_url_host, BrowserBridgeRequest, BrowserBridgeResponse, BrowserBridgeTarget,
    BrowserBridgeTransport, OllamaFastActorConfig, SubprocessBrowserBridge,
    UbuntuAtSpiSubprocessBackend, MAX_BRIDGE_LINE_BYTES,
};

mod providers;
mod runner;
mod storage;
mod target;

pub use providers::{
    ComputerUseStepTrace, DualBrainCostModel, FallbackSlowPlanner, ProviderFastActor,
    ProviderSlowPlanner, StepOutcome,
};
pub use runner::DualBrainRunner;
pub use storage::{
    fingerprint_hex, FileAlayaMacroStore, FileKillSwitch, MAX_ALAYA_MACRO_FILE_BYTES,
};
pub use target::{AllowlistedCliTarget, StructuredDomTarget, StructuredTarget};

#[cfg(test)]
mod tests;
