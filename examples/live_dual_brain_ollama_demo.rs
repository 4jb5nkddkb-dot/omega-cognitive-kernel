//! Live Dual-Brain + Local Ollama + Browser CDP bridge demo (`v4.1.0` Phase 2).
//!
//! Runs a deterministic dry-run by default so it works offline in CI:
//!   `cargo run --example live_dual_brain_ollama_demo --features computer-use`
//!
//! On an Ubuntu machine with Playwright (and optionally Ollama) installed:
//!   `OMEGA_CDP_HEADLESS=0 cargo run --example live_dual_brain_ollama_demo --features computer-use -- --live-cdp --hold-secs 5 --verbose`
//!   `OMEGA_CDP_HEADLESS=0 cargo run --example live_dual_brain_ollama_demo --features computer-use -- --live-cdp --ollama-model qwen2.5:1.5b --hold-secs 5 --verbose`

use std::time::Duration;

#[cfg(feature = "ureq")]
use omega_cognitive_kernel::computer_use::ProviderFastActor;
use omega_cognitive_kernel::computer_use::{
    BrowserBridgeRequest, BrowserBridgeResponse, BrowserBridgeTarget, BrowserBridgeTransport,
    DualBrainRunner, FileKillSwitch, OllamaFastActorConfig, StepOutcome, SubprocessBrowserBridge,
};
use omega_cognitive_kernel::dual_brain::{
    ActionRiskTier, ComputerAction, DualBrainRouter, FastActor, FastProposal, ScreenAnchor,
    SlowPlan, SlowPlanner,
};
#[cfg(feature = "ureq")]
use omega_cognitive_kernel::runtime::OpenAiCompatibleProvider;

const MAX_HOLD_SECS: u64 = 300;
const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 600;

struct OfflineDemoBridge {
    url: String,
    rev: u64,
}

impl BrowserBridgeTransport for OfflineDemoBridge {
    fn send(&mut self, req: &BrowserBridgeRequest) -> Result<BrowserBridgeResponse, String> {
        match req {
            BrowserBridgeRequest::SnapshotDom => {}
            BrowserBridgeRequest::Navigate { url } => {
                self.url = url.clone();
                self.rev += 1;
            }
            BrowserBridgeRequest::Click { .. } | BrowserBridgeRequest::TypeText { .. } => {
                self.rev += 1;
            }
        }
        Ok(BrowserBridgeResponse {
            ok: true,
            domain: "127.0.0.1".to_string(),
            url: self.url.clone(),
            dom_summary: format!("demo_rev={}", self.rev),
            dom_hash: String::new(),
            error: None,
        })
    }
}

struct DemoFastActor;
impl FastActor for DemoFastActor {
    fn propose(&mut self, _anchor: &ScreenAnchor, _goal: &str) -> FastProposal {
        FastProposal {
            action: ComputerAction {
                name: "navigate".to_string(),
                target: "https://example.com".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            },
            confidence: 0.94,
            rationale: "open allowlisted example.com".to_string(),
        }
    }
}

enum ActiveFastActor {
    Demo(DemoFastActor),
    #[cfg(feature = "ureq")]
    Ollama(ProviderFastActor<OpenAiCompatibleProvider>),
}

impl FastActor for ActiveFastActor {
    fn propose(&mut self, anchor: &ScreenAnchor, goal: &str) -> FastProposal {
        match self {
            Self::Demo(a) => a.propose(anchor, goal),
            #[cfg(feature = "ureq")]
            Self::Ollama(a) => a.propose(anchor, goal),
        }
    }
}

struct LoggingFastActor {
    inner: ActiveFastActor,
    verbose: bool,
}

impl FastActor for LoggingFastActor {
    fn propose(&mut self, anchor: &ScreenAnchor, goal: &str) -> FastProposal {
        let proposal = self.inner.propose(anchor, goal);
        if self.verbose {
            println!(
                "[verbose] FastProposal: action={} target={:?} risk_tier={:?} confidence={:.2} rationale={:?}",
                proposal.action.name,
                proposal.action.target,
                proposal.action.risk_tier,
                proposal.confidence,
                proposal.rationale
            );
        }
        proposal
    }
}

struct DemoSlowPlanner;
impl SlowPlanner for DemoSlowPlanner {
    fn plan_recovery(
        &mut self,
        _anchor: &ScreenAnchor,
        _goal: &str,
        _reason: &str,
        _wall_hits: &[String],
    ) -> SlowPlan {
        SlowPlan {
            action: ComputerAction {
                name: "read_dom".to_string(),
                target: "body".to_string(),
                risk_tier: ActionRiskTier::Read,
                expected_state_hash: None,
                approval_token: None,
            },
            calibration_note: "inspect page DOM".to_string(),
            verified: true,
        }
    }
}

fn parse_ollama_model(args: &[String]) -> Result<Option<String>, String> {
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--ollama-model" {
            let model = args
                .get(i + 1)
                .filter(|v| !v.starts_with("--") && !v.trim().is_empty())
                .ok_or_else(|| {
                    "--ollama-model requires a model tag (e.g. qwen2.5:3b)".to_string()
                })?;
            return Ok(Some(model.clone()));
        }
        if let Some(val) = args[i].strip_prefix("--ollama-model=") {
            if val.trim().is_empty() {
                return Err("--ollama-model requires a non-empty model tag".to_string());
            }
            return Ok(Some(val.to_string()));
        }
        i += 1;
    }
    Ok(None)
}

fn parse_hold_secs(args: &[String]) -> Result<u64, String> {
    let mut i = 1;
    while i < args.len() {
        let raw = if args[i] == "--hold-secs" {
            let val = args
                .get(i + 1)
                .filter(|v| !v.starts_with("--") && !v.trim().is_empty())
                .ok_or_else(|| format!("--hold-secs requires an integer in 0..={MAX_HOLD_SECS}"))?;
            Some(val.as_str())
        } else {
            args[i].strip_prefix("--hold-secs=")
        };
        if let Some(val) = raw {
            let secs: u64 = val
                .trim()
                .parse()
                .map_err(|_| format!("--hold-secs must be an integer in 0..={MAX_HOLD_SECS}"))?;
            if secs > MAX_HOLD_SECS {
                return Err(format!("--hold-secs must be <= {MAX_HOLD_SECS} seconds"));
            }
            return Ok(secs);
        }
        i += 1;
    }
    Ok(0)
}

fn parse_timeout_secs(args: &[String]) -> Result<u64, String> {
    let mut i = 1;
    while i < args.len() {
        let raw = if args[i] == "--timeout-secs" {
            let val = args
                .get(i + 1)
                .filter(|v| !v.starts_with("--") && !v.trim().is_empty())
                .ok_or_else(|| {
                    format!("--timeout-secs requires an integer in 1..={MAX_TIMEOUT_SECS}")
                })?;
            Some(val.as_str())
        } else {
            args[i].strip_prefix("--timeout-secs=")
        };
        if let Some(val) = raw {
            let secs: u64 = val.trim().parse().map_err(|_| {
                format!("--timeout-secs must be an integer in 1..={MAX_TIMEOUT_SECS}")
            })?;
            if secs == 0 || secs > MAX_TIMEOUT_SECS {
                return Err(format!(
                    "--timeout-secs must be in 1..={MAX_TIMEOUT_SECS} seconds"
                ));
            }
            return Ok(secs);
        }
        i += 1;
    }
    Ok(DEFAULT_TIMEOUT_SECS)
}

fn print_verbose_outcome(out: &StepOutcome, active_macros: usize) {
    println!("[verbose] RouteDecision: {:?}", out.decision);
    println!("[verbose] Verification: {:?}", out.verification);
    println!(
        "[verbose] Trace: actor_tier={:?} regime={:?} action={} target={:?} hash={} -> {} latency_ms={} token_cost={} active_macros={}",
        out.trace.actor_tier,
        out.trace.regime,
        out.trace.action_name,
        out.trace.action_target,
        out.trace.before_hash,
        out.trace.after_hash,
        out.trace.step_latency_ms,
        out.trace.token_cost,
        active_macros
    );
}

fn build_fast_actor(
    ollama_cfg: &OllamaFastActorConfig,
    use_ollama: bool,
    verbose: bool,
    timeout_secs: u64,
) -> Result<LoggingFastActor, String> {
    let inner = if !use_ollama {
        ActiveFastActor::Demo(DemoFastActor)
    } else {
        #[cfg(feature = "ureq")]
        {
            let provider = ollama_cfg.build_provider(timeout_secs)?;
            println!(
                "Connected live Ollama FastActor: model={} endpoint={} timeout_secs={}",
                ollama_cfg.model, ollama_cfg.endpoint, timeout_secs
            );
            ActiveFastActor::Ollama(ProviderFastActor::new(
                provider,
                Some(ollama_cfg.model.clone()),
            ))
        }
        #[cfg(not(feature = "ureq"))]
        {
            let _ = (ollama_cfg, timeout_secs);
            return Err(
                "--ollama-model requires the `ureq` feature (enabled by default)".to_string(),
            );
        }
    };
    Ok(LoggingFastActor { inner, verbose })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let live_cdp = args.iter().any(|a| a == "--live-cdp");
    let verbose = args.iter().any(|a| a == "--verbose" || a == "-v");
    let ollama_model = parse_ollama_model(&args)?;
    let hold_secs = parse_hold_secs(&args)?;
    let timeout_secs = parse_timeout_secs(&args)?;

    let model_tag = ollama_model.as_deref().unwrap_or("qwen2.5:3b");
    let ollama_cfg = OllamaFastActorConfig::local_default(model_tag);
    ollama_cfg.validate()?;
    println!(
        "Validated Ollama FastActor preset: model={} endpoint={} (loopback-only)",
        ollama_cfg.model, ollama_cfg.endpoint
    );

    let fast_actor = build_fast_actor(&ollama_cfg, ollama_model.is_some(), verbose, timeout_secs)?;
    let macro_path = std::env::temp_dir().join("omega_live_demo_alaya_macros.json");

    if live_cdp {
        println!("Spawning live Playwright CDP bridge: python3 scripts/cdp-bridge-helper.py");
        let transport =
            SubprocessBrowserBridge::spawn("python3", &["scripts/cdp-bridge-helper.py"])?;
        let mut target = BrowserBridgeTarget::new(transport, vec!["example.com".to_string()]);
        let init_anchor = target.init_snapshot()?;
        println!(
            "Initial live CDP anchor: domain={} hash={}",
            init_anchor.domain, init_anchor.state_hash
        );
        let mut runner = DualBrainRunner::new(
            DualBrainRouter::default(),
            fast_actor,
            DemoSlowPlanner,
            target,
            FileKillSwitch::default(),
            None,
        )?
        .with_macro_store_path(&macro_path)?;
        let out = runner.step("open example.com");
        println!(
            "Live CDP step complete: decision={} after_hash={}",
            out.trace.decision, out.trace.after_hash
        );
        if verbose {
            print_verbose_outcome(&out, runner.macro_store().active_len());
        }
        if hold_secs > 0 {
            println!("Holding browser window open for {hold_secs}s...");
            std::thread::sleep(Duration::from_secs(hold_secs));
        }
    } else {
        let mut target = BrowserBridgeTarget::new(
            OfflineDemoBridge {
                url: "http://127.0.0.1:8080/".to_string(),
                rev: 0,
            },
            vec!["127.0.0.1".to_string(), "example.com".to_string()],
        );
        let init_anchor = target.init_snapshot()?;
        println!(
            "Initial dry-run anchor: domain={} hash={}",
            init_anchor.domain, init_anchor.state_hash
        );
        let mut runner = DualBrainRunner::new(
            DualBrainRouter::default(),
            fast_actor,
            DemoSlowPlanner,
            target,
            FileKillSwitch::default(),
            None,
        )?
        .with_macro_store_path(&macro_path)?;
        let out = runner.step("open example.com");
        println!(
            "Dry-run bridge step complete: decision={} after_hash={} active_macros={}",
            out.trace.decision,
            out.trace.after_hash,
            runner.macro_store().active_len()
        );
        if verbose {
            print_verbose_outcome(&out, runner.macro_store().active_len());
        }
    }

    let _ = std::fs::remove_file(&macro_path);
    Ok(())
}
