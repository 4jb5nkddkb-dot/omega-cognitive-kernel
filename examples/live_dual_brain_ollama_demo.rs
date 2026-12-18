//! Live Dual-Brain + Local Ollama + Browser CDP bridge demo (`v4.1.x`).
//!
//! Runs a deterministic dry-run by default so it works offline in CI:
//!   `cargo run --example live_dual_brain_ollama_demo --features computer-use`
//!
//! On an Ubuntu machine with Playwright (and optionally Ollama) installed:
//!   `OMEGA_CDP_HEADLESS=0 cargo run --example live_dual_brain_ollama_demo --features computer-use -- --live-cdp --ollama-model qwen2.5:1.5b --hold-secs 10 --verbose`
//!   `OMEGA_CDP_HEADLESS=0 cargo run --example live_dual_brain_ollama_demo --features computer-use -- --live-cdp --ollama-model qwen2.5:1.5b --slow-model qwen2.5:3b --interactive --macro-file macros.json --screenshot-dir shots --audit-log audit.jsonl --report replay.html --verbose`

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use omega_cognitive_kernel::computer_use::{
    BrowserBridgeRequest, BrowserBridgeResponse, BrowserBridgeTarget, BrowserBridgeTransport,
    DualBrainRunner, FileKillSwitch, OllamaFastActorConfig, StepOutcome, StructuredTarget,
    SubprocessBrowserBridge,
};
#[cfg(feature = "ureq")]
use omega_cognitive_kernel::computer_use::{
    FallbackSlowPlanner, ProviderFastActor, ProviderSlowPlanner,
};
use omega_cognitive_kernel::dual_brain::{
    ActionRiskTier, ComputerAction, DualBrainRouter, FastActor, FastProposal, ScreenAnchor,
    SlowPlan, SlowPlanner,
};
#[cfg(feature = "ureq")]
use omega_cognitive_kernel::runtime::{OpenAiCompatibleConfig, OpenAiCompatibleProvider};
use serde::Serialize;

const MAX_HOLD_SECS: u64 = 300;
const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 600;
const MAX_STEPS: usize = 20;
const MAX_HEDGE_SECS: u64 = 60;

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

enum ActiveSlowPlanner {
    Demo(DemoSlowPlanner),
    #[cfg(feature = "ureq")]
    Provider(ProviderSlowPlanner<OpenAiCompatibleProvider>),
    #[cfg(feature = "ureq")]
    Failover(
        FallbackSlowPlanner<
            ProviderSlowPlanner<OpenAiCompatibleProvider>,
            ProviderSlowPlanner<OpenAiCompatibleProvider>,
        >,
    ),
}

impl SlowPlanner for ActiveSlowPlanner {
    fn plan_recovery(
        &mut self,
        anchor: &ScreenAnchor,
        goal: &str,
        reason: &str,
        wall_hits: &[String],
    ) -> SlowPlan {
        match self {
            Self::Demo(s) => s.plan_recovery(anchor, goal, reason, wall_hits),
            #[cfg(feature = "ureq")]
            Self::Provider(s) => s.plan_recovery(anchor, goal, reason, wall_hits),
            #[cfg(feature = "ureq")]
            Self::Failover(s) => s.plan_recovery(anchor, goal, reason, wall_hits),
        }
    }
}

struct LoggingSlowPlanner {
    inner: ActiveSlowPlanner,
    verbose: bool,
}

impl SlowPlanner for LoggingSlowPlanner {
    fn plan_recovery(
        &mut self,
        anchor: &ScreenAnchor,
        goal: &str,
        reason: &str,
        wall_hits: &[String],
    ) -> SlowPlan {
        let plan = self.inner.plan_recovery(anchor, goal, reason, wall_hits);
        if self.verbose {
            println!(
                "[verbose] SlowPlan: action={} target={:?} risk_tier={:?} verified={} note={:?}",
                plan.action.name,
                plan.action.target,
                plan.action.risk_tier,
                plan.verified,
                plan.calibration_note
            );
        }
        plan
    }
}

#[derive(Debug, Clone, Serialize)]
struct AuditStepRecord {
    step: usize,
    goal: String,
    decision: String,
    actor_tier: String,
    regime: String,
    action_name: String,
    action_target: String,
    before_hash: String,
    after_hash: String,
    latency_ms: u64,
    token_cost: u64,
    active_macros: usize,
    macro_hits: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    state_changed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_expected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verification_error: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    witness_cycle_id: Option<u32>,
    #[serde(default)]
    l2_defensive_mode: bool,
    #[serde(default)]
    l2_blocks_l1_write: bool,
    #[serde(default)]
    l2_cooldown_remaining: u64,
    #[serde(default)]
    l2_blocked_macro_distillation: bool,
    #[serde(default)]
    l1_shadow_macro_candidate: bool,
    #[serde(default)]
    l1_macro_rolled_back: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    screenshot: Option<String>,
}

struct SessionConfig {
    mode_label: &'static str,
    goal: String,
    steps: usize,
    interactive: bool,
    verbose: bool,
    screenshot_dir: Option<PathBuf>,
    audit_log: Option<PathBuf>,
    report_path: Option<PathBuf>,
    expect_text: Vec<String>,
}

fn missing_completion_signals(
    anchor: &omega_cognitive_kernel::dual_brain::ScreenAnchor,
    expect_text: &[String],
) -> Vec<String> {
    if expect_text.is_empty() {
        return Vec::new();
    }
    let haystack = format!("{} {}", anchor.domain, anchor.summary).to_ascii_lowercase();
    expect_text
        .iter()
        .filter(|needle| !haystack.contains(&needle.to_ascii_lowercase()))
        .cloned()
        .collect()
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

fn parse_optional_bounded_u64(
    args: &[String],
    flag: &str,
    min: u64,
    max: u64,
) -> Result<Option<u64>, String> {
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
            return Ok(Some(parsed));
        }
        i += 1;
    }
    Ok(None)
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

fn list_png_files(dir: &Path) -> BTreeSet<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return BTreeSet::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".png") {
                Some(name)
            } else {
                None
            }
        })
        .collect()
}

fn append_audit_record(path: &Path, rec: &AuditStepRecord) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create audit-log dir failed: {e}"))?;
        }
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("open audit-log failed: {e}"))?;
    let line =
        serde_json::to_string(rec).map_err(|e| format!("serialize audit record failed: {e}"))?;
    writeln!(file, "{line}").map_err(|e| format!("write audit-log failed: {e}"))?;
    Ok(())
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn write_html_replay(
    path: &Path,
    mode_label: &str,
    records: &[AuditStepRecord],
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create report dir failed: {e}"))?;
        }
    }
    let total_steps = records.len();
    let total_latency: u64 = records.iter().map(|r| r.latency_ms).sum();
    let total_tokens: u64 = records.iter().map(|r| r.token_cost).sum();
    let final_macros = records.last().map(|r| r.active_macros).unwrap_or(0);
    let final_hits = records.last().map(|r| r.macro_hits).unwrap_or(0);

    let mut html = String::new();
    html.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    html.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n");
    html.push_str("<title>Omega Akashic Replay</title>\n<style>\n");
    html.push_str("body{margin:0;padding:24px;background:#0f1419;color:#e6edf3;font-family:-apple-system,BlinkMacSystemFont,Segoe UI,Roboto,sans-serif;}\n");
    html.push_str("h1{margin:0 0 8px;font-size:22px;}\n");
    html.push_str(".meta{display:flex;flex-wrap:wrap;gap:12px;margin:0 0 24px;font-size:13px;color:#9da7b3;}\n");
    html.push_str(
        ".kpi{background:#161b22;border:1px solid #30363d;border-radius:8px;padding:8px 12px;}\n",
    );
    html.push_str(".kpi b{color:#e6edf3;}\n");
    html.push_str(".card{background:#161b22;border:1px solid #30363d;border-radius:10px;padding:16px;margin-bottom:16px;}\n");
    html.push_str(
        ".row{display:flex;flex-wrap:wrap;align-items:center;gap:8px;margin-bottom:8px;}\n",
    );
    html.push_str(".badge{display:inline-block;padding:2px 8px;border-radius:999px;font-size:12px;font-weight:600;background:#21262d;border:1px solid #30363d;}\n");
    html.push_str(".fast{color:#3fb950;border-color:#238636;}\n");
    html.push_str(".slow{color:#d29922;border-color:#9e6a03;}\n");
    html.push_str(".macro{color:#58a6ff;border-color:#1f6feb;}\n");
    html.push_str("code{background:#0d1117;padding:2px 6px;border-radius:4px;font-size:12px;color:#c9d1d9;}\n");
    html.push_str(".shot{margin-top:12px;}\n");
    html.push_str(".shot img{max-width:100%;border-radius:8px;border:1px solid #30363d;}\n");
    html.push_str("</style>\n</head>\n<body>\n");
    html.push_str(&format!(
        "<h1>Omega Akashic Replay ({})</h1>\n",
        escape_html(mode_label)
    ));
    html.push_str("<div class=\"meta\">\n");
    html.push_str(&format!(
        "<div class=\"kpi\">Steps: <b>{total_steps}</b></div>\n"
    ));
    html.push_str(&format!(
        "<div class=\"kpi\">Total Latency: <b>{total_latency} ms</b></div>\n"
    ));
    html.push_str(&format!(
        "<div class=\"kpi\">Total Tokens: <b>{total_tokens}</b></div>\n"
    ));
    html.push_str(&format!(
        "<div class=\"kpi\">Alaya Active Macros: <b>{final_macros}</b></div>\n"
    ));
    html.push_str(&format!(
        "<div class=\"kpi\">Macro Hits: <b>{final_hits}</b></div>\n"
    ));
    html.push_str("</div>\n");

    for rec in records {
        let tier_lower = rec.actor_tier.to_lowercase();
        let tier_cls = if tier_lower.contains("macro") {
            "badge macro"
        } else if tier_lower.contains("slow") {
            "badge slow"
        } else {
            "badge fast"
        };
        html.push_str("<div class=\"card\">\n<div class=\"row\">\n");
        html.push_str(&format!("<b>Step {}</b>", rec.step));
        html.push_str(&format!(
            "<span class=\"{tier_cls}\">{}</span>",
            escape_html(&rec.actor_tier)
        ));
        html.push_str(&format!(
            "<span class=\"badge\">{}</span>",
            escape_html(&rec.regime)
        ));
        html.push_str(&format!(
            "<span class=\"badge\">{}</span>",
            escape_html(&rec.decision)
        ));
        html.push_str(&format!(
            "<span class=\"badge\">{} ms · {} tok</span>",
            rec.latency_ms, rec.token_cost
        ));
        html.push_str("</div>\n");
        html.push_str(&format!(
            "<div class=\"row\">Goal: <code>{}</code></div>\n",
            escape_html(&rec.goal)
        ));
        html.push_str(&format!(
            "<div class=\"row\">Action: <code>{}({})</code> &nbsp; Anchor: <code>{} &rarr; {}</code></div>\n",
            escape_html(&rec.action_name),
            escape_html(&rec.action_target),
            escape_html(&rec.before_hash),
            escape_html(&rec.after_hash)
        ));
        if let Some(ref shot) = rec.screenshot {
            let escaped = escape_html(shot);
            html.push_str(&format!(
                "<div class=\"shot\"><img src=\"{escaped}\" alt=\"Step {} screenshot\"></div>\n",
                rec.step
            ));
        }
        html.push_str("</div>\n");
    }

    html.push_str("</body>\n</html>\n");
    fs::write(path, html).map_err(|e| format!("write report failed: {e}"))?;
    Ok(())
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

fn load_domain_lessons(path: &Path, allow_domains: &[String], max_lessons: usize) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let normalized_domains: Vec<String> = allow_domains
        .iter()
        .map(|d| d.trim().to_ascii_lowercase())
        .filter(|d| !d.is_empty())
        .collect();
    let mut matched = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("- ") else {
            continue;
        };
        let rest = rest.trim();
        if let Some(after_open) = rest.strip_prefix('[') {
            if let Some(close_idx) = after_open.find(']') {
                let tag = after_open[..close_idx].trim().to_ascii_lowercase();
                let mut body = after_open[close_idx + 1..].trim();
                // Optional L1 lifecycle tag right after `[domain]`: `[shadow]`, `[active]`, `[rolled_back]`.
                if let Some(after_status) = body.strip_prefix('[') {
                    if let Some(s_end) = after_status.find(']') {
                        let status = after_status[..s_end].trim().to_ascii_lowercase();
                        if status == "rolled_back" {
                            continue;
                        }
                        if matches!(status.as_str(), "shadow" | "active") {
                            body = after_status[s_end + 1..].trim();
                        }
                    }
                }
                if body.is_empty() {
                    continue;
                }
                let domain_matches = tag == "global"
                    || tag == "*"
                    || normalized_domains.is_empty()
                    || normalized_domains.iter().any(|d| {
                        d == &tag
                            || d.ends_with(&format!(".{tag}"))
                            || tag.ends_with(&format!(".{d}"))
                    });
                if domain_matches {
                    matched.push(format!("[{tag}] {body}"));
                }
                continue;
            }
        }
        if !rest.is_empty() {
            matched.push(rest.to_string());
        }
    }
    if matched.len() > max_lessons {
        matched.split_off(matched.len() - max_lessons)
    } else {
        matched
    }
}

#[cfg(feature = "ureq")]
fn build_single_slow_provider(
    role_label: &str,
    model: &str,
    base_url: Option<&str>,
    api_key_env: Option<&str>,
    timeout_secs: u64,
    lessons: &[String],
) -> Result<ProviderSlowPlanner<OpenAiCompatibleProvider>, String> {
    let provider = if let Some(url) = base_url {
        let api_key = match api_key_env {
            Some(env_name) => {
                let val = std::env::var(env_name)
                    .map_err(|_| format!("{role_label} api-key-env {env_name} is not set"))?;
                if val.trim().is_empty() {
                    return Err(format!("{role_label} api-key-env {env_name} is empty"));
                }
                Some(val)
            }
            None => None,
        };
        let cfg = OpenAiCompatibleConfig {
            base_url: url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            api_key,
            timeout_secs,
        };
        println!(
            "Connected {role_label} SlowPlanner: model={} base_url={} timeout_secs={}",
            cfg.model, cfg.base_url, timeout_secs
        );
        OpenAiCompatibleProvider::new(cfg)
            .map_err(|e| format!("{role_label} provider init: {e}"))?
    } else {
        let cfg = OllamaFastActorConfig::local_default(model);
        cfg.validate()?;
        println!(
            "Connected {role_label} local Ollama SlowPlanner: model={} endpoint={} timeout_secs={}",
            cfg.model, cfg.endpoint, timeout_secs
        );
        cfg.build_provider(timeout_secs)?
    };
    Ok(ProviderSlowPlanner::new(provider, Some(model.to_string())).with_lessons(lessons.to_vec()))
}

#[allow(clippy::too_many_arguments)]
fn build_slow_planner(
    slow_model: Option<&str>,
    slow_base_url: Option<&str>,
    slow_api_key_env: Option<&str>,
    backup_model: Option<&str>,
    backup_base_url: Option<&str>,
    backup_api_key_env: Option<&str>,
    hedge_secs: Option<u64>,
    verbose: bool,
    timeout_secs: u64,
    lessons: &[String],
) -> Result<LoggingSlowPlanner, String> {
    if backup_model.is_some() && slow_model.is_none() {
        return Err("--backup-slow-model requires --slow-model to be set".to_string());
    }
    let Some(model) = slow_model else {
        return Ok(LoggingSlowPlanner {
            inner: ActiveSlowPlanner::Demo(DemoSlowPlanner),
            verbose,
        });
    };

    #[cfg(feature = "ureq")]
    {
        let primary = build_single_slow_provider(
            "primary",
            model,
            slow_base_url,
            slow_api_key_env,
            timeout_secs,
            lessons,
        )?;
        let inner = if let Some(b_model) = backup_model {
            let backup = build_single_slow_provider(
                "backup",
                b_model,
                backup_base_url,
                backup_api_key_env,
                timeout_secs,
                lessons,
            )?;
            let mut failover = FallbackSlowPlanner::new(primary, backup);
            if let Some(secs) = hedge_secs {
                println!(
                    "Enabled hedged SlowPlanner failover: backup launches after {secs}s if primary has not answered"
                );
                failover = failover.with_hedge_after(Duration::from_secs(secs));
            } else {
                println!(
                    "Enabled sequential SlowPlanner failover: backup runs if primary fails or returns unverified JSON"
                );
            }
            ActiveSlowPlanner::Failover(failover)
        } else {
            ActiveSlowPlanner::Provider(primary)
        };
        Ok(LoggingSlowPlanner { inner, verbose })
    }

    #[cfg(not(feature = "ureq"))]
    {
        let _ = (
            model,
            slow_base_url,
            slow_api_key_env,
            backup_model,
            backup_base_url,
            backup_api_key_env,
            hedge_secs,
            verbose,
            timeout_secs,
        );
        Err("--slow-model requires the `ureq` feature (enabled by default)".to_string())
    }
}

fn execute_goal_steps<T: StructuredTarget>(
    runner: &mut DualBrainRunner<LoggingFastActor, LoggingSlowPlanner, T>,
    cfg: &SessionConfig,
    goal: &str,
    global_step: &mut usize,
    records: &mut Vec<AuditStepRecord>,
) -> Result<(), String> {
    let mut last_noop_sig: Option<(String, String, String, String)> = None;
    let mut repeat_noop_count: usize = 0;
    let mut last_verified_read_anchor: Option<String> = None;
    let mut consecutive_verified_reads: usize = 0;

    for local_step in 1..=cfg.steps {
        *global_step += 1;
        let before_shots = cfg
            .screenshot_dir
            .as_deref()
            .map(list_png_files)
            .unwrap_or_default();

        let out = runner.step(goal);
        let active_macros = runner.macro_store().active_len();
        let macro_hits = runner.macro_hits();

        let captured_shot = cfg.screenshot_dir.as_deref().and_then(|dir| {
            let after_shots = list_png_files(dir);
            let newest = after_shots.difference(&before_shots).last().cloned();
            newest.map(|name| dir.join(name).to_string_lossy().into_owned())
        });

        println!(
            "{} step {local_step}/{} (#{}) complete: decision={} after_hash={} active_macros={} macro_hits={}",
            cfg.mode_label,
            cfg.steps,
            *global_step,
            out.trace.decision,
            out.trace.after_hash,
            active_macros,
            macro_hits
        );
        if cfg.verbose {
            print_verbose_outcome(&out, active_macros, macro_hits);
        }

        let decision_note = runner
            .last_execution_error()
            .map(ToString::to_string)
            .or_else(|| match &out.decision {
                omega_cognitive_kernel::dual_brain::RouteDecision::EscalateSlow {
                    reason, ..
                }
                | omega_cognitive_kernel::dual_brain::RouteDecision::RequireApproval {
                    reason,
                    ..
                }
                | omega_cognitive_kernel::dual_brain::RouteDecision::Halted { reason } => {
                    Some(reason.clone())
                }
                _ => None,
            });
        let rec = AuditStepRecord {
            step: *global_step,
            goal: goal.to_string(),
            decision: out.trace.decision.clone(),
            actor_tier: format!("{:?}", out.trace.actor_tier),
            regime: format!("{:?}", out.trace.regime),
            action_name: out.trace.action_name.clone(),
            action_target: out.trace.action_target.clone(),
            before_hash: out.trace.before_hash.clone(),
            after_hash: out.trace.after_hash.clone(),
            latency_ms: out.trace.step_latency_ms,
            token_cost: out.trace.token_cost,
            active_macros,
            macro_hits,
            state_changed: out.verification.as_ref().map(|v| v.state_changed),
            matched_expected: out.verification.as_ref().map(|v| v.matched_expected),
            verification_error: out.verification.as_ref().map(|v| v.error),
            witness_cycle_id: out.trace.witness_cycle_id,
            l2_defensive_mode: out.trace.l2_defensive_mode,
            l2_blocks_l1_write: out.trace.l2_blocks_l1_write,
            l2_cooldown_remaining: out.trace.l2_cooldown_remaining,
            l2_blocked_macro_distillation: out.trace.l2_blocked_macro_distillation,
            l1_shadow_macro_candidate: out.trace.l1_shadow_macro_candidate,
            l1_macro_rolled_back: out.trace.l1_macro_rolled_back,
            note: decision_note,
            screenshot: captured_shot,
        };
        if let Some(ref audit_path) = cfg.audit_log {
            append_audit_record(audit_path, &rec)?;
        }
        let halted = matches!(
            out.decision,
            omega_cognitive_kernel::dual_brain::RouteDecision::Halted { .. }
        );
        let unchanged = rec.state_changed == Some(false)
            || (!rec.before_hash.is_empty() && rec.before_hash == rec.after_hash);
        if unchanged {
            let sig = (
                rec.action_name.clone(),
                rec.action_target.clone(),
                rec.before_hash.clone(),
                rec.after_hash.clone(),
            );
            if last_noop_sig.as_ref() == Some(&sig) {
                repeat_noop_count += 1;
            } else {
                last_noop_sig = Some(sig);
                repeat_noop_count = 1;
            }
        } else {
            last_noop_sig = None;
            repeat_noop_count = 0;
        }
        if rec.action_name == "read_dom" && rec.matched_expected == Some(true) && unchanged {
            if last_verified_read_anchor.as_deref() == Some(rec.after_hash.as_str()) {
                consecutive_verified_reads += 1;
            } else {
                last_verified_read_anchor = Some(rec.after_hash.clone());
                consecutive_verified_reads = 1;
            }
        } else {
            last_verified_read_anchor = None;
            consecutive_verified_reads = 0;
        }
        let missing_signals = if cfg.expect_text.is_empty() {
            Vec::new()
        } else {
            let live_anchor = runner.target().snapshot_anchor();
            missing_completion_signals(&live_anchor, &cfg.expect_text)
        };
        let completion_gate_ok = missing_signals.is_empty();
        if !completion_gate_ok
            && (rec.witness_cycle_id.is_some() || consecutive_verified_reads >= 2)
        {
            println!(
                "[completion-gate] waiting for expected signals ({}) before early stop.",
                missing_signals.join(", ")
            );
        }
        let macro_sequence_done = rec.decision == "execute_alaya_macro"
            && rec.matched_expected == Some(true)
            && !runner.has_pending_macro_steps()
            && completion_gate_ok;
        let witness_cycle_done = rec
            .witness_cycle_id
            .filter(|_| rec.matched_expected == Some(true) && completion_gate_ok);
        let verified_read_done = consecutive_verified_reads >= 2 && completion_gate_ok;
        let repeated_noop_stuck = repeat_noop_count >= 3;
        let stop_anchor = rec.after_hash.clone();
        records.push(rec);

        if halted {
            println!("[circuit-breaker] kill switch halted execution; stopping turn.");
            break;
        }
        if macro_sequence_done {
            println!(
                "[circuit-breaker] alaya macro sequence completed and verified on anchor ({stop_anchor}); stopping early."
            );
            break;
        }
        if let Some(cycle_id) = witness_cycle_done {
            println!(
                "[circuit-breaker] witness cycle #{cycle_id} verified on anchor ({stop_anchor}); stopping early."
            );
            break;
        }
        if verified_read_done {
            println!(
                "[circuit-breaker] goal verified via repeated read_dom on stable anchor ({stop_anchor}); stopping early."
            );
            break;
        }
        if repeated_noop_stuck {
            println!(
                "[circuit-breaker] 3 consecutive identical no-op steps on unchanged anchor ({stop_anchor}); stopping early to avoid burning API quota."
            );
            break;
        }
    }
    Ok(())
}

fn run_session<T: StructuredTarget>(
    runner: &mut DualBrainRunner<LoggingFastActor, LoggingSlowPlanner, T>,
    cfg: &SessionConfig,
) -> Result<(), String> {
    let mut global_step = 0usize;
    let mut records = Vec::new();

    if cfg.interactive {
        println!(
            "Interactive mode active ({} steps/turn). Type a goal and press Enter ('quit' to exit).",
            cfg.steps
        );
        let stdin = io::stdin();
        let mut handle = stdin.lock();
        let mut line = String::new();
        loop {
            print!("omega> ");
            let _ = io::stdout().flush();
            line.clear();
            let bytes = handle
                .read_line(&mut line)
                .map_err(|e| format!("stdin read error: {e}"))?;
            if bytes == 0 {
                println!();
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if matches!(trimmed, "quit" | "exit" | ":q") {
                break;
            }
            execute_goal_steps(runner, cfg, trimmed, &mut global_step, &mut records)?;
        }
    } else {
        execute_goal_steps(runner, cfg, &cfg.goal, &mut global_step, &mut records)?;
    }

    if let Some(ref report_path) = cfg.report_path {
        write_html_replay(report_path, cfg.mode_label, &records)?;
        println!("Wrote Akashic HTML replay: {}", report_path.display());
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let live_cdp = args.iter().any(|a| a == "--live-cdp");
    let verbose = args.iter().any(|a| a == "--verbose" || a == "-v");
    let interactive = args.iter().any(|a| a == "--interactive" || a == "-i");
    let ollama_model = parse_optional_string(&args, "--ollama-model")?;
    let slow_model = parse_optional_string(&args, "--slow-model")?;
    let slow_base_url = parse_optional_string(&args, "--slow-base-url")?;
    let slow_api_key_env = parse_optional_string(&args, "--slow-api-key-env")?;
    let backup_slow_model = parse_optional_string(&args, "--backup-slow-model")?;
    let backup_slow_base_url = parse_optional_string(&args, "--backup-slow-base-url")?;
    let backup_slow_api_key_env = parse_optional_string(&args, "--backup-slow-api-key-env")?;
    let slow_hedge_secs =
        parse_optional_bounded_u64(&args, "--slow-hedge-secs", 0, MAX_HEDGE_SECS)?;
    let goal =
        parse_optional_string(&args, "--goal")?.unwrap_or_else(|| "open example.com".to_string());
    let custom_domains = parse_repeated_strings(&args, "--allow-domain")?;
    let macro_file_arg = parse_optional_string(&args, "--macro-file")?;
    let screenshot_dir = parse_optional_string(&args, "--screenshot-dir")?;
    let audit_log = parse_optional_string(&args, "--audit-log")?.map(PathBuf::from);
    let report_path = parse_optional_string(&args, "--report")?.map(PathBuf::from);
    let kill_switch_path = parse_optional_string(&args, "--kill-switch")?.map(PathBuf::from);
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
    let lessons_file = parse_optional_string(&args, "--lessons-file")?.map(PathBuf::from);
    let effective_domains = if custom_domains.is_empty() {
        vec!["example.com".to_string()]
    } else {
        custom_domains.clone()
    };
    let approved_lessons = match lessons_file.as_deref() {
        Some(path) => load_domain_lessons(path, &effective_domains, 5),
        None => Vec::new(),
    };
    if !approved_lessons.is_empty() {
        println!(
            "[lessons] Loaded {} approved lesson(s) for domains {:?}:",
            approved_lessons.len(),
            effective_domains
        );
        for item in &approved_lessons {
            println!("  - {item}");
        }
    }
    let slow_planner = build_slow_planner(
        slow_model.as_deref(),
        slow_base_url.as_deref(),
        slow_api_key_env.as_deref(),
        backup_slow_model.as_deref(),
        backup_slow_base_url.as_deref(),
        backup_slow_api_key_env.as_deref(),
        slow_hedge_secs,
        verbose,
        timeout_secs,
        &approved_lessons,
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
    if let Some(ref audit_path) = audit_log {
        println!("Appending Akashic audit log: {}", audit_path.display());
    }

    let expect_text = parse_repeated_strings(&args, "--expect-text")?;
    if !expect_text.is_empty() {
        println!(
            "Completion gate (--expect-text): {}",
            expect_text.join(", ")
        );
    }
    let session_cfg = SessionConfig {
        mode_label: if live_cdp {
            "Live CDP"
        } else {
            "Dry-run bridge"
        },
        goal,
        steps,
        interactive,
        verbose,
        screenshot_dir: screenshot_dir.as_ref().map(PathBuf::from),
        audit_log,
        report_path,
        expect_text,
    };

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
            "Allowed domains: {:?} | Interactive: {} | Steps/turn: {}",
            allowlist, session_cfg.interactive, session_cfg.steps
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
            slow_planner,
            target,
            FileKillSwitch::new(kill_switch_path.clone()),
            None,
        )?
        .with_macro_store_path(&macro_path)?;
        run_session(&mut runner, &session_cfg)?;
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
            slow_planner,
            target,
            FileKillSwitch::new(kill_switch_path.clone()),
            None,
        )?
        .with_macro_store_path(&macro_path)?;
        run_session(&mut runner, &session_cfg)?;
    }

    if cleanup_macro_file {
        let _ = fs::remove_file(&macro_path);
    }
    Ok(())
}
