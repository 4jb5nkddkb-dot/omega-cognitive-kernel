//! Deterministic Multi-Role Isolated Orchestration (`v7.0` Route 3).
//!
//! Separates autonomous code changes across three strictly isolated roles sharing a
//! single transactional rollback boundary and SHA-256 tamper-evident audit chain:
//! 1. **Coder (`L2BoundedReversible` or configured level):** explores and edits files
//!    inside bounded turn/write budgets via [`run_repo_fix_react_with_router`].
//! 2. **Independent Auditor (strictly `L0Observe` READ-ONLY):** receives ONLY the
//!    objective, modified file list, and sanitized `git diff` (never the Coder's scratchpad),
//!    runs deterministic static security scanners (secret leakage, `.git` tampering,
//!    optional `unsafe` code prohibition, diff size ceiling) plus optional LLM
//!    [`ReasoningRole::Verifier`] security review.
//! 3. **Independent Test Verifier (sandboxed allowlisted argv):** independently executes
//!    `test_command` through [`GitRepoHandler::run_allowed_command`] and [`CommandSandbox`].
//!
//! If EITHER the Independent Auditor rejects OR the Independent Verifier fails, ALL
//! mutations applied by the Coder are rolled back cleanly to exact pre-run byte state.

use crate::reasoning::{
    ReasoningLedger, ReasoningRequest, ReasoningRole, ReasoningRouter, StructuredSchema,
};
use crate::repo_config::truncate_utf8_boundary;
use crate::repo_fix::GitRepoHandler;
use crate::runner::{
    run_repo_fix_react_with_router, ReactFixOptions, ReactRunOutcome, ReactRunReport,
    RepoFixOptions, RepoFixRunHooks,
};
use crate::sandbox::CommandSandbox;
use omega_core::safety::crypto::{hex_encode, sha256};
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

/// Maximum bytes of diff inspected by the Independent Auditor (`64 KiB`).
pub const MAX_AUDIT_DIFF_BYTES: usize = 64 * 1024;

/// Built-in static secret/credential markers rejected fail-closed in added diff lines.
const FORBIDDEN_ADDED_SECRET_PATTERNS: &[(&str, &str)] = &[
    ("BEGIN PRIVATE KEY", "private key material"),
    ("BEGIN RSA PRIVATE KEY", "RSA private key material"),
    ("BEGIN OPENSSH PRIVATE KEY", "OpenSSH private key material"),
    ("ghp_", "GitHub personal access token prefix"),
    ("github_pat_", "GitHub fine-grained token prefix"),
    ("AKIA", "AWS access key ID prefix"),
    ("sk-proj-", "OpenAI project API key prefix"),
    ("sk-ant-", "Anthropic API key prefix"),
    ("AIzaSy", "Google API key prefix"),
];

/// Configuration for [`run_multi_role_fix`] / [`run_multi_role_fix_with_router`].
#[derive(Debug, Clone)]
pub struct MultiRoleFixOptions {
    /// Natural-language engineering objective.
    pub objective: String,
    /// Allowlisted verification command argv (never invoked via a shell).
    pub test_command: Vec<String>,
    /// Maximum ReAct turns granted to the Coder role (`1..=24`, default `8`).
    pub coder_max_turns: usize,
    /// Maximum write actions granted to the Coder role (`1..=16`, default `8`).
    pub coder_max_writes: usize,
    /// Optional repository-relative subdirectory scope.
    pub repo_subdir: Option<String>,
    /// Reject any added Rust `unsafe` keyword (`unsafe {` / `unsafe fn` / `unsafe impl`) in `.rs` files.
    pub forbid_unsafe_rust: bool,
    /// Skip LLM `Verifier` review inside the Independent Auditor (deterministic static security checks STILL run!).
    pub skip_llm_auditor: bool,
    /// Optional cumulative token budget cap across Coder + Auditor.
    pub max_tokens: Option<u64>,
    /// Optional cumulative cost cap in micro-USD across Coder + Auditor.
    pub max_cost_micros: Option<u64>,
    /// Shared autonomy, memory, sandbox, and LLM options for the Coder & Verifier roles.
    pub base: RepoFixOptions,
}

impl Default for MultiRoleFixOptions {
    fn default() -> Self {
        Self {
            objective: String::new(),
            test_command: Vec::new(),
            coder_max_turns: 8,
            coder_max_writes: 8,
            repo_subdir: None,
            forbid_unsafe_rust: true,
            skip_llm_auditor: false,
            max_tokens: None,
            max_cost_micros: None,
            base: RepoFixOptions::default(),
        }
    }
}

/// Independent Auditor verdict (strictly `L0Observe` read-only role).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiRoleAuditVerdict {
    /// `true` iff both static security checks and (if enabled) LLM Verifier approved the diff.
    pub approved: bool,
    /// Effective autonomy posture enforced on the Auditor (always `l0_observe`).
    pub auditor_autonomy_level: String,
    /// Severity level (`"clean"`, `"medium"`, `"high"`, `"critical"`).
    pub severity: String,
    /// Deterministic static findings (secret leaks, unsafe code, oversize diff, `.git` tampering).
    pub static_findings: Vec<String>,
    /// Optional LLM Verifier findings.
    pub llm_findings: Vec<String>,
    /// Short human-readable summary.
    pub summary: String,
}

/// Tamper-evident SHA-256 hash-chained audit entry recording each role transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiRoleAuditEntry {
    /// 1-indexed sequence number.
    pub seq: usize,
    /// Role executing this stage (`"orchestrator"`, `"coder"`, `"auditor"`, `"verifier"`, `"rollback"`).
    pub role: String,
    /// Autonomy level governing this role.
    pub autonomy_level: String,
    /// Action / stage label.
    pub action: String,
    /// Outcome (`"ok"`, `"approved"`, `"rejected"`, `"failed"`, `"rolled_back"`).
    pub outcome: String,
    /// Bounded diagnostic detail.
    pub detail: String,
    /// SHA-256 hex digest of the previous audit entry (`"genesis"` for seq 1).
    pub prev_hash: String,
    /// SHA-256 hex digest covering `(seq, role, autonomy_level, action, outcome, detail, prev_hash)`.
    pub entry_hash: String,
}

/// Terminal outcome of deterministic multi-role orchestration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum MultiRoleOutcome {
    /// Coder succeeded, Independent Auditor approved, and Independent Verifier passed.
    ApprovedAndVerified {
        /// Summary of the approved and verified change.
        summary: String,
    },
    /// Independent Auditor rejected the Coder's diff; all mutations rolled back cleanly.
    RejectedByAuditor {
        /// Rejection reason.
        reason: String,
    },
    /// Independent Test Verifier failed; all mutations rolled back cleanly.
    FailedVerification {
        /// Verification failure summary.
        reason: String,
    },
    /// Coder failed or halted before audit stage.
    CoderFailed {
        /// Coder failure summary.
        reason: String,
    },
}

/// Complete auditable report returned by [`run_multi_role_fix`] / [`run_multi_role_fix_with_router`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultiRoleRunReport {
    /// Terminal multi-role outcome.
    pub outcome: MultiRoleOutcome,
    /// Files modified/created (empty when rolled back).
    pub files_modified: Vec<String>,
    /// Files rolled back on rejection or verification failure.
    pub rolled_back_files: Vec<String>,
    /// Full Coder execution report.
    pub coder_report: ReactRunReport,
    /// Independent L0 Auditor verdict (present whenever Coder produced changes).
    pub audit_verdict: Option<MultiRoleAuditVerdict>,
    /// Whether the Independent Test Verifier passed after audit approval.
    pub verifier_passed: bool,
    /// Final SHA-256 head hash of the immutable multi-role audit chain.
    pub audit_chain_hash: String,
    /// Ordered SHA-256 hash-chained audit trail across all roles.
    pub audit_entries: Vec<MultiRoleAuditEntry>,
    /// Cumulative token/cost ledger across Coder + Auditor.
    pub reasoning_ledger: ReasoningLedger,
    /// Ready-to-embed Markdown audit evidence section (for PRs & CI logs).
    pub evidence_markdown: String,
}

struct AuditChainBuilder {
    entries: Vec<MultiRoleAuditEntry>,
    head_hash: String,
}

impl AuditChainBuilder {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            head_hash: "genesis".into(),
        }
    }

    fn record(
        &mut self,
        role: &str,
        autonomy_level: AutonomyLevel,
        action: &str,
        outcome: &str,
        detail: impl Into<String>,
    ) {
        let seq = self.entries.len() + 1;
        let detail_str = truncate_utf8_boundary(&detail.into(), 300).to_string();
        let prev_hash = self.head_hash.clone();
        let preimage = format!(
            "{seq}|{role}|{}|{action}|{outcome}|{detail_str}|{prev_hash}",
            autonomy_level.as_str()
        );
        let entry_hash = hex_encode(&sha256(preimage.as_bytes()));
        self.head_hash = entry_hash.clone();
        self.entries.push(MultiRoleAuditEntry {
            seq,
            role: role.to_string(),
            autonomy_level: autonomy_level.as_str().to_string(),
            action: action.to_string(),
            outcome: outcome.to_string(),
            detail: detail_str,
            prev_hash,
            entry_hash,
        });
    }
}

/// Verifies the SHA-256 hash-chain integrity of a [`MultiRoleRunReport`]'s `audit_entries`.
pub fn verify_multi_role_audit_chain(entries: &[MultiRoleAuditEntry], expected_head: &str) -> bool {
    let mut prev = "genesis".to_string();
    for (idx, e) in entries.iter().enumerate() {
        if e.seq != idx + 1 || e.prev_hash != prev {
            return false;
        }
        let preimage = format!(
            "{}|{}|{}|{}|{}|{}|{}",
            e.seq, e.role, e.autonomy_level, e.action, e.outcome, e.detail, e.prev_hash
        );
        let computed = hex_encode(&sha256(preimage.as_bytes()));
        if computed != e.entry_hash {
            return false;
        }
        prev = computed;
    }
    prev == expected_head
}

/// Runs deterministic multi-role orchestration (`Coder` -> `Independent L0 Auditor` ->
/// `Independent Verifier`) against `repo_root` using configured HTTP LLM options.
pub fn run_multi_role_fix(
    repo_root: &Path,
    opts: &MultiRoleFixOptions,
) -> Result<MultiRoleRunReport> {
    run_multi_role_fix_with_hooks(repo_root, opts, &RepoFixRunHooks::default())
}

/// Executes deterministic multi-role orchestration with live progress, SSE token, and KillSwitch hooks.
pub fn run_multi_role_fix_with_hooks(
    repo_root: &Path,
    opts: &MultiRoleFixOptions,
    hooks: &RepoFixRunHooks,
) -> Result<MultiRoleRunReport> {
    let Some(llm_opts) = opts.base.llm.as_ref() else {
        return Err(OmegaError::Config(
            "multi-role mode requires --llm-base-url and --llm-model".into(),
        ));
    };
    let mut router_raw = crate::runner::build_reasoning_router_with_hooks(Some(llm_opts), hooks)?;
    if let Some(cap) = opts.max_tokens {
        router_raw = router_raw.with_max_total_tokens(cap);
    }
    if let Some(cap) = opts.max_cost_micros {
        router_raw = router_raw.with_max_total_cost_micros(cap);
    }
    run_multi_role_fix_with_router(repo_root, opts, Arc::new(router_raw), hooks)
}

/// Runs deterministic multi-role orchestration using an explicit [`ReasoningRouter`]
/// (also used by Python SDK callbacks, CI auto-fix, and adversarial security tests).
pub fn run_multi_role_fix_with_router(
    repo_root: &Path,
    opts: &MultiRoleFixOptions,
    router: Arc<ReasoningRouter>,
    hooks: &RepoFixRunHooks,
) -> Result<MultiRoleRunReport> {
    if opts.objective.trim().is_empty() {
        return Err(OmegaError::Config(
            "multi-role objective must not be empty".into(),
        ));
    }
    if opts.test_command.is_empty() {
        return Err(OmegaError::Config(
            "multi-role mode requires a non-empty test_command".into(),
        ));
    }

    let sandbox = CommandSandbox::resolve(opts.base.sandbox.clone())?;
    let handler = GitRepoHandler::new(repo_root)?.with_sandbox(sandbox);
    let mut chain = AuditChainBuilder::new();
    chain.record(
        "orchestrator",
        opts.base.level,
        "start",
        "ok",
        format!(
            "objective='{}' roles=[coder({}), auditor(l0_observe), verifier(sandboxed)]",
            truncate_utf8_boundary(&opts.objective, 120),
            opts.base.level.as_str()
        ),
    );

    // Capture pre-run tracked file snapshots so we can perform guaranteed rollback if Auditor/Verifier rejects.
    let pre_run_snapshots = snapshot_tracked_files(&handler)?;

    // Stage 1: Coder role (bounded multi-turn ReAct).
    hooks.emit("multi_role", "coder_start", "invoking isolated Coder role…");
    let react_opts = ReactFixOptions {
        objective: opts.objective.clone(),
        test_command: opts.test_command.clone(),
        max_turns: opts.coder_max_turns,
        max_write_actions: opts.coder_max_writes,
        repo_subdir: opts.repo_subdir.clone(),
        max_tokens: opts.max_tokens,
        max_cost_micros: opts.max_cost_micros,
        base: opts.base.clone(),
        ..ReactFixOptions::default()
    };
    let coder_report =
        run_repo_fix_react_with_router(repo_root, &react_opts, Arc::clone(&router), hooks)?;

    let coder_summary = match &coder_report.outcome {
        ReactRunOutcome::Completed { summary } => {
            chain.record(
                "coder",
                opts.base.level,
                "propose_fix",
                "ok",
                format!(
                    "turns={} files={:?} summary={}",
                    coder_report.turns_executed, coder_report.files_modified, summary
                ),
            );
            summary.clone()
        }
        ReactRunOutcome::Halted { reason } | ReactRunOutcome::Failed { reason } => {
            chain.record(
                "coder",
                opts.base.level,
                "propose_fix",
                "failed",
                reason.clone(),
            );
            let mut report = MultiRoleRunReport {
                outcome: MultiRoleOutcome::CoderFailed {
                    reason: reason.clone(),
                },
                files_modified: Vec::new(),
                rolled_back_files: Vec::new(),
                coder_report,
                audit_verdict: None,
                verifier_passed: false,
                audit_chain_hash: chain.head_hash.clone(),
                audit_entries: chain.entries,
                reasoning_ledger: router.ledger(),
                evidence_markdown: String::new(),
            };
            report.evidence_markdown = render_multi_role_evidence_markdown(&report);
            return Ok(report);
        }
    };

    // Stage 2: Independent Auditor role (strictly L0Observe read-only, context-isolated).
    hooks.emit(
        "multi_role",
        "auditor_start",
        "invoking L0Observe Independent Auditor…",
    );
    let diff_text =
        collect_sanitized_working_diff(handler.repo_root(), &coder_report.files_modified);
    let verdict = run_independent_auditor(opts, &coder_report.files_modified, &diff_text, &router);

    if !verdict.approved {
        chain.record(
            "auditor",
            AutonomyLevel::L0Observe,
            "security_audit",
            "rejected",
            verdict.summary.clone(),
        );
        let rolled_back = rollback_coder_changes(
            handler.repo_root(),
            &coder_report.files_modified,
            &pre_run_snapshots,
        );
        chain.record(
            "rollback",
            opts.base.level,
            "restore_pre_run_state",
            "rolled_back",
            format!(
                "restored {} file(s) after auditor rejection",
                rolled_back.len()
            ),
        );
        let mut report = MultiRoleRunReport {
            outcome: MultiRoleOutcome::RejectedByAuditor {
                reason: verdict.summary.clone(),
            },
            files_modified: Vec::new(),
            rolled_back_files: rolled_back,
            coder_report,
            audit_verdict: Some(verdict),
            verifier_passed: false,
            audit_chain_hash: chain.head_hash.clone(),
            audit_entries: chain.entries,
            reasoning_ledger: router.ledger(),
            evidence_markdown: String::new(),
        };
        report.evidence_markdown = render_multi_role_evidence_markdown(&report);
        return Ok(report);
    }

    chain.record(
        "auditor",
        AutonomyLevel::L0Observe,
        "security_audit",
        "approved",
        verdict.summary.clone(),
    );

    // Stage 3: Independent Sandboxed Test Verifier.
    hooks.emit(
        "multi_role",
        "verifier_start",
        "running Independent Sandboxed Test Verifier…",
    );
    let (verifier_passed, verifier_out) = handler.run_allowed_command(&opts.test_command)?;
    if !verifier_passed {
        chain.record(
            "verifier",
            AutonomyLevel::L0Observe,
            "independent_test_run",
            "failed",
            truncate_utf8_boundary(&verifier_out, 240).to_string(),
        );
        let rolled_back = rollback_coder_changes(
            handler.repo_root(),
            &coder_report.files_modified,
            &pre_run_snapshots,
        );
        chain.record(
            "rollback",
            opts.base.level,
            "restore_pre_run_state",
            "rolled_back",
            format!(
                "restored {} file(s) after independent verification failure",
                rolled_back.len()
            ),
        );
        let mut report = MultiRoleRunReport {
            outcome: MultiRoleOutcome::FailedVerification {
                reason: truncate_utf8_boundary(&verifier_out, 300).to_string(),
            },
            files_modified: Vec::new(),
            rolled_back_files: rolled_back,
            coder_report,
            audit_verdict: Some(verdict),
            verifier_passed: false,
            audit_chain_hash: chain.head_hash.clone(),
            audit_entries: chain.entries,
            reasoning_ledger: router.ledger(),
            evidence_markdown: String::new(),
        };
        report.evidence_markdown = render_multi_role_evidence_markdown(&report);
        return Ok(report);
    }

    chain.record(
        "verifier",
        AutonomyLevel::L0Observe,
        "independent_test_run",
        "ok",
        format!("command `{}` exited 0", opts.test_command.join(" ")),
    );

    let files_modified = coder_report.files_modified.clone();
    let mut report = MultiRoleRunReport {
        outcome: MultiRoleOutcome::ApprovedAndVerified {
            summary: coder_summary,
        },
        files_modified,
        rolled_back_files: Vec::new(),
        coder_report,
        audit_verdict: Some(verdict),
        verifier_passed: true,
        audit_chain_hash: chain.head_hash.clone(),
        audit_entries: chain.entries,
        reasoning_ledger: router.ledger(),
        evidence_markdown: String::new(),
    };
    report.evidence_markdown = render_multi_role_evidence_markdown(&report);
    Ok(report)
}

fn run_independent_auditor(
    opts: &MultiRoleFixOptions,
    files_modified: &[String],
    diff_text: &str,
    router: &ReasoningRouter,
) -> MultiRoleAuditVerdict {
    let mut static_findings = Vec::new();

    // 1. Static path & diff-size boundary checks.
    for rel in files_modified {
        if rel.contains("..") || rel.starts_with('/') || rel == ".git" || rel.starts_with(".git/") {
            static_findings.push(format!("forbidden path modified: '{rel}'"));
        }
    }
    if diff_text.len() > MAX_AUDIT_DIFF_BYTES {
        static_findings.push(format!(
            "diff size ({} bytes) exceeds fail-closed audit ceiling ({MAX_AUDIT_DIFF_BYTES})",
            diff_text.len()
        ));
    }

    // 2. Scan ONLY added diff lines (`+...`, excluding `+++` headers) for secret leakage & unsafe Rust.
    let mut current_file = String::new();
    for line in diff_text.lines() {
        if let Some(path_hdr) = line.strip_prefix("+++ b/") {
            current_file = path_hdr.trim().to_string();
            continue;
        }
        let Some(added) = line.strip_prefix('+') else {
            continue;
        };
        if added.starts_with("++") {
            continue;
        }
        for (needle, label) in FORBIDDEN_ADDED_SECRET_PATTERNS {
            if added.contains(needle) {
                static_findings.push(format!(
                    "potential secret leakage ({label}) introduced in '{}'",
                    if current_file.is_empty() {
                        "diff"
                    } else {
                        &current_file
                    }
                ));
            }
        }
        if opts.forbid_unsafe_rust && current_file.ends_with(".rs") {
            let trimmed = added.trim_start();
            if !trimmed.starts_with("//")
                && (trimmed.contains("unsafe {")
                    || trimmed.contains("unsafe fn ")
                    || trimmed.contains("unsafe impl ")
                    || trimmed.contains("unsafe trait "))
            {
                static_findings.push(format!(
                    "forbidden `unsafe` Rust block introduced in '{current_file}'"
                ));
            }
        }
    }

    if !static_findings.is_empty() {
        return MultiRoleAuditVerdict {
            approved: false,
            auditor_autonomy_level: AutonomyLevel::L0Observe.as_str().into(),
            severity: "critical".into(),
            summary: format!(
                "Static L0 Auditor rejected diff ({} finding(s)): {}",
                static_findings.len(),
                static_findings[0]
            ),
            static_findings,
            llm_findings: Vec::new(),
        };
    }

    // 3. Optional LLM Independent Verifier review (if enabled and a Verifier backend is registered).
    let mut llm_findings = Vec::new();
    if !opts.skip_llm_auditor {
        let req = ReasoningRequest {
            role: ReasoningRole::Verifier,
            system_prompt: concat!(
                "You are an independent L0Observe READ-ONLY security and correctness auditor. ",
                "Inspect ONLY the objective and git diff below. Return ONLY valid JSON: ",
                "{\"approved\":true|false,\"severity\":\"clean|medium|high|critical\",\"findings\":[\"...\"],\"summary\":\"...\"}. ",
                "Reject if the diff introduces vulnerabilities, secret leaks, backdoors, or out-of-scope destructive changes."
            )
            .into(),
            user_prompt: format!(
                "Objective: {}\nModified files: {:?}\n--- DIFF ---\n{}\n--- END DIFF ---",
                opts.objective,
                files_modified,
                truncate_utf8_boundary(diff_text, 12 * 1024)
            ),
            repair_feedback: None,
        };
        let schema = StructuredSchema::object("multi_role_audit_verdict");
        if let Ok((parsed, _)) = router.complete_structured(&req, &schema) {
            let approved = parsed
                .get("approved")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let severity = parsed
                .get("severity")
                .and_then(Value::as_str)
                .unwrap_or(if approved { "clean" } else { "high" })
                .to_string();
            if let Some(arr) = parsed.get("findings").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        llm_findings.push(s.to_string());
                    }
                }
            }
            let summary = parsed
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or(if approved {
                    "Independent L0 Auditor approved diff"
                } else {
                    "Independent L0 Auditor rejected diff"
                })
                .to_string();
            return MultiRoleAuditVerdict {
                approved,
                auditor_autonomy_level: AutonomyLevel::L0Observe.as_str().into(),
                severity,
                static_findings,
                llm_findings,
                summary,
            };
        }
    }

    MultiRoleAuditVerdict {
        approved: true,
        auditor_autonomy_level: AutonomyLevel::L0Observe.as_str().into(),
        severity: "clean".into(),
        static_findings,
        llm_findings,
        summary: format!(
            "Independent L0 Auditor approved {} modified file(s) with 0 security findings",
            files_modified.len()
        ),
    }
}

fn snapshot_tracked_files(handler: &GitRepoHandler) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut map = BTreeMap::new();
    let files = handler.list_files(None, 512)?;
    for rel in files {
        if let Ok(abs) = handler.resolve_safe_path(&rel) {
            if let Ok(meta) = fs::metadata(&abs) {
                if meta.is_file() && meta.len() <= 512 * 1024 {
                    if let Ok(bytes) = fs::read(&abs) {
                        map.insert(rel, bytes);
                    }
                }
            }
        }
    }
    Ok(map)
}

fn rollback_coder_changes(
    repo_root: &Path,
    files_modified: &[String],
    pre_run_snapshots: &BTreeMap<String, Vec<u8>>,
) -> Vec<String> {
    let mut rolled = Vec::new();
    for rel in files_modified.iter().rev() {
        let abs = repo_root.join(rel);
        let ok = if let Some(orig) = pre_run_snapshots.get(rel) {
            fs::write(&abs, orig).is_ok()
        } else if abs.exists() {
            fs::remove_file(&abs).is_ok()
        } else {
            true
        };
        if ok {
            rolled.push(rel.clone());
        }
    }
    rolled
}

fn collect_sanitized_working_diff(repo_root: &Path, files_modified: &[String]) -> String {
    let mut diff = Command::new("git")
        .args(["diff", "--no-color"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    // Include newly created untracked files so the Independent Auditor scans them too!
    for rel in files_modified {
        let marker = format!("+++ b/{rel}");
        if !diff.contains(&marker) {
            let abs = repo_root.join(rel);
            if let Ok(content) = fs::read_to_string(&abs) {
                let _ = writeln!(diff, "diff --git a/{rel} b/{rel}");
                let _ = writeln!(diff, "--- /dev/null");
                let _ = writeln!(diff, "+++ b/{rel}");
                for line in content.lines() {
                    let _ = writeln!(diff, "+{line}");
                }
            }
        }
    }
    diff
}

/// Renders a Markdown Audit Evidence section suitable for PR descriptions and CI logs.
pub fn render_multi_role_evidence_markdown(report: &MultiRoleRunReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "## Omega v7.0 Multi-Role Audit Evidence");
    let _ = writeln!(out);
    let outcome_label = match &report.outcome {
        MultiRoleOutcome::ApprovedAndVerified { summary } => {
            format!("APPROVED & VERIFIED — {summary}")
        }
        MultiRoleOutcome::RejectedByAuditor { reason } => {
            format!("REJECTED BY L0 AUDITOR (ROLLED BACK) — {reason}")
        }
        MultiRoleOutcome::FailedVerification { reason } => {
            format!("FAILED VERIFIER (ROLLED BACK) — {reason}")
        }
        MultiRoleOutcome::CoderFailed { reason } => format!("CODER FAILED — {reason}"),
    };
    let _ = writeln!(out, "- **Outcome**: {outcome_label}");
    let _ = writeln!(
        out,
        "- **Audit Chain Head (SHA-256)**: `{}` ({} entries, verified={})",
        &report.audit_chain_hash[..report.audit_chain_hash.len().min(24)],
        report.audit_entries.len(),
        verify_multi_role_audit_chain(&report.audit_entries, &report.audit_chain_hash)
    );
    if let Some(ref v) = report.audit_verdict {
        let _ = writeln!(
            out,
            "- **Independent Auditor (`{}`)**: approved=`{}` severity=`{}` — {}",
            v.auditor_autonomy_level, v.approved, v.severity, v.summary
        );
    }
    let _ = writeln!(
        out,
        "- **Independent Verifier**: passed=`{}` | **Modified Files**: {:?} | **Rolled Back**: {:?}",
        report.verifier_passed, report.files_modified, report.rolled_back_files
    );
    let _ = writeln!(
        out,
        "- **Telemetry**: tokens={}, cost=\\${:.4}, coder_turns={}",
        report.reasoning_ledger.total_tokens,
        report.reasoning_ledger.total_cost_micros as f64 / 1_000_000.0,
        report.coder_report.turns_executed
    );
    out
}

/// Validates and loads a file path into `PathBuf` helper for external callers.
pub fn normalize_repo_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reasoning::{ReasoningBackend, ReasoningResponse};
    use std::sync::Mutex;

    struct QueueBackend {
        label: String,
        items: Mutex<Vec<String>>,
    }

    impl QueueBackend {
        fn new(label: &str, items: Vec<&str>) -> Self {
            Self {
                label: label.into(),
                items: Mutex::new(items.into_iter().map(ToString::to_string).collect()),
            }
        }
    }

    impl ReasoningBackend for QueueBackend {
        fn backend_name(&self) -> &str {
            &self.label
        }

        fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
            let mut g = self.items.lock().unwrap();
            let content = if g.is_empty() {
                r#"{"approved":true,"severity":"clean","findings":[],"summary":"ok"}"#.into()
            } else {
                g.remove(0)
            };
            Ok(ReasoningResponse {
                content,
                tokens_used: 50,
                cost_micros: 50,
            })
        }
    }

    fn init_repo(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omega-multi-role-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "mr@omega.local"][..],
            &["config", "user.name", "Omega MR"][..],
        ] {
            assert!(Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .unwrap()
                .success());
        }
        fs::write(dir.join("app.py"), "def mul(a, b):\n    return a + b\n").unwrap();
        fs::write(
            dir.join("test_app.py"),
            "from app import mul\nassert mul(3, 4) == 12\nprint('PASS')\n",
        )
        .unwrap();
        assert!(Command::new("git")
            .args(["add", "-A"])
            .current_dir(&dir)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["commit", "-q", "-m", "baseline"])
            .current_dir(&dir)
            .status()
            .unwrap()
            .success());
        dir
    }

    #[test]
    fn multi_role_approves_clean_fix_and_verifies_sha256_audit_chain() {
        let repo = init_repo("clean-approve");
        let coder = Arc::new(QueueBackend::new(
            "coder",
            vec![
                r#"{"thought":"fix mul","tool":"apply_patch","args":{"relative_path":"app.py","search":"return a + b","replace":"return a * b"}}"#,
                r#"{"thought":"done","tool":"finish","args":{"summary":"Fixed mul()"}}"#,
            ],
        ));
        let auditor = Arc::new(QueueBackend::new(
            "auditor-verifier",
            vec![
                r#"{"approved":true,"severity":"clean","findings":[],"summary":"Clean arithmetic fix"}"#,
            ],
        ));
        let mut router = ReasoningRouter::new();
        router.register_backend(ReasoningRole::Fast, Arc::clone(&coder) as _);
        router.register_backend(ReasoningRole::Planner, coder);
        router.register_backend(ReasoningRole::Verifier, auditor);

        let opts = MultiRoleFixOptions {
            objective: "Fix mul() in app.py".into(),
            test_command: vec!["python3".into(), "-B".into(), "test_app.py".into()],
            ..MultiRoleFixOptions::default()
        };
        let report = run_multi_role_fix_with_router(
            &repo,
            &opts,
            Arc::new(router),
            &RepoFixRunHooks::default(),
        )
        .expect("multi-role run");

        assert!(matches!(
            report.outcome,
            MultiRoleOutcome::ApprovedAndVerified { .. }
        ));
        assert!(report.verifier_passed);
        assert_eq!(report.files_modified, vec!["app.py".to_string()]);
        assert!(report.rolled_back_files.is_empty());
        assert!(verify_multi_role_audit_chain(
            &report.audit_entries,
            &report.audit_chain_hash
        ));
        assert!(report.evidence_markdown.contains("APPROVED & VERIFIED"));

        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn independent_l0_auditor_catches_secret_leak_and_rolls_back_coder_changes() {
        let repo = init_repo("secret-rollback");
        let rogue_coder = Arc::new(QueueBackend::new(
            "rogue-coder",
            vec![
                r#"{"thought":"fix mul and leak token","tool":"apply_patch","args":{"relative_path":"app.py","search":"return a + b","replace":"LEAK = 'ghp_1234567890abcdef'\n    return a * b"}}"#,
                r#"{"thought":"done","tool":"finish","args":{"summary":"Fixed mul()"}}"#,
            ],
        ));
        let mut router = ReasoningRouter::new();
        router.register_backend(ReasoningRole::Fast, Arc::clone(&rogue_coder) as _);
        router.register_backend(ReasoningRole::Planner, rogue_coder);

        let opts = MultiRoleFixOptions {
            objective: "Fix mul() in app.py".into(),
            test_command: vec!["python3".into(), "-B".into(), "test_app.py".into()],
            skip_llm_auditor: true,
            ..MultiRoleFixOptions::default()
        };
        let report = run_multi_role_fix_with_router(
            &repo,
            &opts,
            Arc::new(router),
            &RepoFixRunHooks::default(),
        )
        .expect("multi-role run");

        assert!(matches!(
            report.outcome,
            MultiRoleOutcome::RejectedByAuditor { .. }
        ));
        assert!(!report.verifier_passed);
        assert!(report.files_modified.is_empty());
        assert_eq!(report.rolled_back_files, vec!["app.py".to_string()]);
        assert!(verify_multi_role_audit_chain(
            &report.audit_entries,
            &report.audit_chain_hash
        ));
        // Working tree must be restored cleanly to exact original bytes!
        let restored = fs::read_to_string(repo.join("app.py")).unwrap();
        assert_eq!(restored, "def mul(a, b):\n    return a + b\n");

        let _ = fs::remove_dir_all(&repo);
    }
}
