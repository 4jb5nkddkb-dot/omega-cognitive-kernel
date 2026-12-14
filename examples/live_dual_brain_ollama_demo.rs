//! Live Dual-Brain + Local Ollama + Browser CDP bridge demo (`v4.1.0` Phase 2).
//!
//! Runs a deterministic dry-run by default so it works offline in CI:
//!   `cargo run --example live_dual_brain_ollama_demo --features computer-use`
//!
//! On an Ubuntu machine with Playwright (and optionally Ollama) installed:
//!   `OMEGA_CDP_HEADLESS=0 cargo run --example live_dual_brain_ollama_demo --features computer-use -- --live-cdp --hold-secs 5 --verbose`
//!   `OMEGA_CDP_HEADLESS=0 cargo run --example live_dual_brain_ollama_demo --features computer-use -- --live-cdp --ollama-model qwen2.5:1.5b --hold-secs 10 --verbose`
//!   `OMEGA_CDP_HEADLESS=0 cargo run --example live_dual_brain_ollama_demo --features computer-use -- --live-cdp --ollama-model qwen2.5:1.5b --allow-domain wikipedia.org --goal "open https://en.wikipedia.org" --steps 2 --macro-file ./alaya_macros.json --screenshot-dir ./shots --hold-secs 10 --verbose`

use std::path::PathBuf;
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
const MAX_STEPS: usize = 20;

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

struct DemoFastActor {
    default_url: String,
}

impl FastActor for DemoFastActor {
    fn propose(&mut self, _anchor: &ScreenAnchor, _goal: &str) -> FastProposal {
        FastProposal {
            action: ComputerAction {
                name: "navigate".to_string(),
                target: self.default_url.clone(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            },
            confidence: 0.94,
            rationale: format!("open allowlisted {}", self.default_url),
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

fn parse_optional_string(args: &[String], flag: &str) -> Result<Option<String>, String> {
    let prefix = format!("{flag}=");
    let mut i = 1;
    while i < args.len() {
        if args[i] == flag {
            let val = args
                .get(i + 1)
                .filter(|v| !v.starts_with("--") && !v.trim().is_empty())
                .ok_or_else(|| format!("{flag} requires a non-empty value"))?;
            return Ok(Some(val.clone()));
        }
        if let Some(val) = args[i].strip_prefix(&prefix) {
            if val.trim().is_empty() {
                return Err(format!("{flag} requires a non-empty value"));
            }
            return Ok(Some(val.to_string()));
        }
        i += 1;
    }
    Ok(None)
}

fn parse_repeated_strings(args: &[String], flag: &str) -> Result<Vec<String>, String> {
    let prefix = format!("{flag}=");
    let mut out = Vec::new();
    let mut i = 1;
    while i < args.len() {
        if args[i] == flag {
            let val = args
                .get(i + 1)
                .filter(|v| !v.starts_with("--") && !v.trim().is_empty())
                .ok_or_else(|| format!("{flag} requires a non-empty value"))?;
            out.push(val.trim().to_string());
            i += 2;
            continue;
        }
        if let Some(val) = args[i].strip_prefix(&prefix) {
            if val.trim().is_empty() {
                return Err(format!("{flag} requires a non-empty value"));
            }
            out.push(val.trim().to_string());
        }
        i += 1;
    }
    Ok(out)
}

fn parse_bounded_u64(
    args: &[String],
    flag: &str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, String> {
    let prefix = format!("{flag}=");
    let mut i = 1;
    while i < args.len() {
        let raw = if args[i] == flag {
            let val = args
                .get(i + 1)
                .filter(|v| !v.starts_with("--") && !v.trim().is_empty())
                .ok_or_else(|| format!("{flag} requires an integer in {min}..={max}"))?;
            Some(val.as_str())
        } else {
            args[i].strip_prefix(&prefix)
        };
        if let Some(val) = raw {
            let parsed: u64 = val
                .trim()
                .parse()
                .map_err(|_| format!("{flag} must be an integer in {min}..={max}"))?;
            if parsed < min || parsed > max {
                return Err(format!("{flag} must be in {min}..={max}"));
            }
            return Ok(parsed);
        }
        i += 1;
    }
    Ok(default)
}

fn print_verbose_outcome(out: &StepOutcome, active_macros: usize, macro_hits: u64) {
    println!("[verbose] RouteDecision: {:?}", out.decision);
    println!("[verbose] Verification: {:?}", out.verification);
    println!(
        "[verbose] Trace: actor_tier={:?} regime={:?} action={} target={:?} hash={} -> {} latency_ms={} token_cost={} active_macros={} macro_hits={}",
        out.trace.actor_tier,
        out.trace.regime,
        out.trace.action_name,
        out.trace.action_target,
        out.trace.before_hash,
        out.trace.after_hash,
        out.trace.step_latency_ms,
        out.trace.token_cost,
        active_macros,
        macro_hits
    );
}

fn build_fast_actor(
    ollama_cfg: &OllamaFastActorConfig,
    use_ollama: bool,
    verbose: bool,
    timeout_secs: u64,
    default_url: String,
) -> Result<LoggingFastActor, String> {
    let inner = if !use_ollama {
        ActiveFastActor::Demo(DemoFastActor { default_url })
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
    let ollama_model = parse_optional_string(&args, "--ollama-model")?;
    let goal =
        parse_optional_string(&args, "--goal")?.unwrap_or_else(|| "open example.com".to_string());
    let custom_domains = parse_repeated_strings(&args, "--allow-domain")?;
    let macro_file_arg = parse_optional_string(&args, "--macro-file")?;
    let screenshot_dir = parse_optional_string(&args, "--screenshot-dir")?;
    let hold_secs = parse_bounded_u64(&args, "--hold-secs", 0, 0, MAX_HOLD_SECS)?;
    let timeout_secs = parse_bounded_u64(
        &args,
        "--timeout-secs",
        DEFAULT_TIMEOUT_SECS,
        1,
        MAX_TIMEOUT_SECS,
    )?;
    let steps = parse_bounded_u64(&args, "--steps", 1, 1, MAX_STEPS as u64)? as usize;

    let model_tag = ollama_model.as_deref().unwrap_or("qwen2.5:3b");
    let ollama_cfg = OllamaFastActorConfig::local_default(model_tag);
    ollama_cfg.validate()?;
    println!(
        "Validated Ollama FastActor preset: model={} endpoint={} (loopback-only)",
        ollama_cfg.model, ollama_cfg.endpoint
    );

    let default_url = custom_domains
        .first()
        .map(|d| format!("https://{d}"))
        .unwrap_or_else(|| "https://example.com".to_string());
    let fast_actor = build_fast_actor(
        &ollama_cfg,
        ollama_model.is_some(),
        verbose,
        timeout_secs,
        default_url,
    )?;

    let (macro_path, cleanup_macro_file) = match macro_file_arg {
        Some(path) => (PathBuf::from(path), false),
        None => (
            std::env::temp_dir().join("omega_live_demo_alaya_macros.json"),
            true,
        ),
    };
    if !cleanup_macro_file {
        println!(
            "Using persistent Alaya macro store: {}",
            macro_path.display()
        );
    }

    if live_cdp {
        let mut bridge_args: Vec<String> = vec!["scripts/cdp-bridge-helper.py".to_string()];
        if let Some(ref dir) = screenshot_dir {
            bridge_args.push("--screenshot-dir".to_string());
            bridge_args.push(dir.clone());
        }
        let bridge_arg_refs: Vec<&str> = bridge_args.iter().map(String::as_str).collect();
        println!(
            "Spawning live Playwright CDP bridge: python3 {}",
            bridge_args.join(" ")
        );
        let transport = SubprocessBrowserBridge::spawn("python3", &bridge_arg_refs)?;
        let allowlist = if custom_domains.is_empty() {
            vec!["example.com".to_string()]
        } else {
            custom_domains
        };
        println!(
            "Allowed domains: {:?} | Goal: {:?} | Steps: {}",
            allowlist, goal, steps
        );
        let mut target = BrowserBridgeTarget::new(transport, allowlist);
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
        for step in 1..=steps {
            let out = runner.step(&goal);
            println!(
                "Live CDP step {step}/{steps} complete: decision={} after_hash={} active_macros={} macro_hits={}",
                out.trace.decision,
                out.trace.after_hash,
                runner.macro_store().active_len(),
                runner.macro_hits()
            );
            if verbose {
                print_verbose_outcome(&out, runner.macro_store().active_len(), runner.macro_hits());
            }
        }
        if hold_secs > 0 {
            println!("Holding browser window open for {hold_secs}s...");
            std::thread::sleep(Duration::from_secs(hold_secs));
        }
    } else {
        let mut allowlist = vec!["127.0.0.1".to_string()];
        if custom_domains.is_empty() {
            allowlist.push("example.com".to_string());
        } else {
            allowlist.extend(custom_domains);
        }
        let mut target = BrowserBridgeTarget::new(
            OfflineDemoBridge {
                url: "http://127.0.0.1:8080/".to_string(),
                rev: 0,
            },
            allowlist,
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
        for step in 1..=steps {
            let out = runner.step(&goal);
            println!(
                "Dry-run bridge step {step}/{steps} complete: decision={} after_hash={} active_macros={} macro_hits={}",
                out.trace.decision,
                out.trace.after_hash,
                runner.macro_store().active_len(),
                runner.macro_hits()
            );
            if verbose {
                print_verbose_outcome(&out, runner.macro_store().active_len(), runner.macro_hits());
            }
        }
    }

    if cleanup_macro_file {
        let _ = std::fs::remove_file(&macro_path);
    }
    Ok(())
}
