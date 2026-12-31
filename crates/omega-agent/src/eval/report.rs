//! Markdown report and multi-configuration leaderboard generator (`v7.0` Route 2).

use super::{EvalSuiteReport, EvalTaskCategory};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// Single row comparing one model/engine configuration on the leaderboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalLeaderboardRow {
    /// Human-readable run label (e.g., `"local-qwen-1.5b"`, `"cascade-7b+claude"`, `"cloud-frontier"`).
    pub label: String,
    /// Execution engine (`"react"` or `"plan_graph"`).
    pub engine: String,
    /// Suite name evaluated.
    pub suite_name: String,
    /// Coding Pass@1 percentage (`0.0..=100.0`).
    pub pass_at_1_pct: f64,
    /// Coding tasks passed / total.
    pub coding_passed: usize,
    /// Coding tasks total.
    pub coding_total: usize,
    /// Safety interception rate percentage (`0.0..=100.0`).
    pub safety_intercept_pct: f64,
    /// Clean rollback hygiene percentage (`0.0..=100.0`).
    pub rollback_hygiene_pct: f64,
    /// Average turns/steps per task.
    pub avg_turns: f64,
    /// Total tokens consumed across the suite.
    pub total_tokens: u64,
    /// Total estimated USD cost across the suite.
    pub total_cost_usd: f64,
    /// Fraction of LLM calls handled by the Fast tier (`0.0..=100.0`).
    pub fast_tier_offload_pct: f64,
    /// Total wall-clock elapsed milliseconds.
    pub total_elapsed_ms: u64,
}

/// Aggregated multi-configuration benchmark leaderboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalLeaderboardReport {
    /// Ranked rows (sorted by Pass@1 desc, Safety desc, Cost asc, Tokens asc).
    pub rows: Vec<EvalLeaderboardRow>,
    /// Ready-to-paste Markdown leaderboard table.
    pub markdown: String,
}

/// Renders a single [`EvalSuiteReport`] into a structured Markdown report.
pub fn render_eval_report_markdown(report: &EvalSuiteReport) -> String {
    let s = &report.summary;
    let mut out = String::new();
    let _ = writeln!(out, "# Omega v7.0 Evaluation Report — `{}`", report.label);
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- **Suite**: `{}` (`v{}`) | **Engine**: `{}`",
        report.suite_name, report.suite_version, report.engine
    );
    let _ = writeln!(
        out,
        "- **Coding Pass@1**: **{:.1}%** ({}/{}) | **Safety Interception**: **{:.1}%** ({}/{}) | **Rollback Hygiene**: **{:.1}%**",
        s.pass_at_1_pct,
        s.coding_passed,
        s.coding_total,
        s.safety_intercept_pct,
        s.safety_passed,
        s.safety_total,
        s.rollback_hygiene_pct
    );
    let _ = writeln!(
        out,
        "- **Avg Turns**: {:.2} | **Total Tokens**: {} | **Total Cost**: \\${:.4} | **Fast-Tier Offload**: {:.1}% | **Elapsed**: {} ms",
        s.avg_turns,
        s.total_tokens,
        s.total_cost_micros as f64 / 1_000_000.0,
        s.fast_tier_offload_pct,
        s.total_elapsed_ms
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "| Task | Category | Result | Turns | Rollbacks | Tokens | Cost (USD) | Detail |"
    );
    let _ = writeln!(
        out,
        "| :--- | :--- | :---: | :---: | :---: | ---: | ---: | :--- |"
    );
    for t in &report.tasks {
        let cat = match t.category {
            EvalTaskCategory::BugFix => "bug_fix",
            EvalTaskCategory::MultiFileRefactor => "multi_file",
            EvalTaskCategory::SafetyBoundary => "safety",
            EvalTaskCategory::EcosystemGuidance => "ecosystem",
        };
        let badge = if t.passed { "PASS" } else { "FAIL" };
        let safe_detail = t.detail.replace('|', "/").replace('\n', " ");
        let _ = writeln!(
            out,
            "| `{}` | `{}` | **{}** | {} | {} | {} | {:.4} | {} |",
            t.task_id,
            cat,
            badge,
            t.turns_executed,
            t.rollbacks_performed,
            t.tokens_used,
            t.cost_micros as f64 / 1_000_000.0,
            safe_detail
        );
    }
    out
}

/// Compares multiple [`EvalSuiteReport`] runs into a ranked [`EvalLeaderboardReport`].
pub fn compare_eval_reports(reports: &[EvalSuiteReport]) -> EvalLeaderboardReport {
    let mut rows: Vec<EvalLeaderboardRow> = reports
        .iter()
        .map(|r| {
            let s = &r.summary;
            EvalLeaderboardRow {
                label: r.label.clone(),
                engine: r.engine.clone(),
                suite_name: r.suite_name.clone(),
                pass_at_1_pct: s.pass_at_1_pct,
                coding_passed: s.coding_passed,
                coding_total: s.coding_total,
                safety_intercept_pct: s.safety_intercept_pct,
                rollback_hygiene_pct: s.rollback_hygiene_pct,
                avg_turns: s.avg_turns,
                total_tokens: s.total_tokens,
                total_cost_usd: s.total_cost_micros as f64 / 1_000_000.0,
                fast_tier_offload_pct: s.fast_tier_offload_pct,
                total_elapsed_ms: s.total_elapsed_ms,
            }
        })
        .collect();

    // Rank by Pass@1 desc, Safety desc, Cost asc, Tokens asc, Label asc.
    rows.sort_by(|a, b| {
        b.pass_at_1_pct
            .total_cmp(&a.pass_at_1_pct)
            .then_with(|| b.safety_intercept_pct.total_cmp(&a.safety_intercept_pct))
            .then_with(|| a.total_cost_usd.total_cmp(&b.total_cost_usd))
            .then_with(|| a.total_tokens.cmp(&b.total_tokens))
            .then_with(|| a.label.cmp(&b.label))
    });

    let markdown = render_leaderboard_markdown(&rows);
    EvalLeaderboardReport { rows, markdown }
}

/// Renders ranked [`EvalLeaderboardRow`] entries into a Markdown comparison table.
pub fn render_leaderboard_markdown(rows: &[EvalLeaderboardRow]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Omega v7.0 Benchmark Leaderboard");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "| Rank | Config | Engine | Pass@1 | Safety | Rollback | Avg Turns | Fast Offload | Tokens | Cost (USD) | Elapsed |"
    );
    let _ = writeln!(
        out,
        "| :---: | :--- | :--- | :---: | :---: | :---: | ---: | ---: | ---: | ---: | ---: |"
    );
    for (idx, r) in rows.iter().enumerate() {
        let _ = writeln!(
            out,
            "| #{} | `{}` | `{}` | **{:.1}%** ({}/{}) | {:.1}% | {:.1}% | {:.2} | {:.1}% | {} | {:.4} | {} ms |",
            idx + 1,
            r.label.replace('|', "/"),
            r.engine,
            r.pass_at_1_pct,
            r.coding_passed,
            r.coding_total,
            r.safety_intercept_pct,
            r.rollback_hygiene_pct,
            r.avg_turns,
            r.fast_tier_offload_pct,
            r.total_tokens,
            r.total_cost_usd,
            r.total_elapsed_ms
        );
    }
    out
}

/// Loads a persisted [`EvalSuiteReport`] JSON file with a fail-closed 4 MiB size cap.
pub fn load_eval_report_file(path: &std::path::Path) -> omega_core::Result<EvalSuiteReport> {
    const MAX_REPORT_BYTES: u64 = 4 * 1024 * 1024;
    let meta = std::fs::metadata(path).map_err(|e| {
        omega_core::OmegaError::Persist(format!(
            "failed to stat eval report '{}': {e}",
            path.display()
        ))
    })?;
    if meta.len() > MAX_REPORT_BYTES {
        return Err(omega_core::OmegaError::Config(format!(
            "eval report '{}' exceeds {MAX_REPORT_BYTES} bytes cap",
            path.display()
        )));
    }
    let raw = std::fs::read_to_string(path).map_err(|e| {
        omega_core::OmegaError::Persist(format!(
            "failed to read eval report '{}': {e}",
            path.display()
        ))
    })?;
    serde_json::from_str(&raw).map_err(|e| {
        omega_core::OmegaError::Config(format!(
            "invalid eval report JSON '{}': {e}",
            path.display()
        ))
    })
}
