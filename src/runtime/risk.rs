//! Three-tier tool risk classification matrix (`read_only` / `reversible_write` / `destructive`)
//! with least-privilege defaults and pre-execution checkpoint hooks (`v2.4.0` Phase 1).

use crate::error::{OmegaError, Result};
use crate::{new_uuid, now_utc, UtcTimestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Mutex;
use uuid::Uuid;

/// Canonical risk taxonomy (single authoritative definition in `omega-core`).
pub use omega_core::RiskTier;
/// Three-tier operational risk classification for outbound MCP tools.
///
/// This three-tier MCP-tool view is derived from the canonical four-tier
/// [`RiskTier`]: `ReadOnly` ↔ `Read`, `ReversibleWrite` ↔ `ReversibleWrite`,
/// and `Destructive` ↔ `Destructive`. `ClickSafe` has no distinct MCP-tool
/// equivalent and maps to `ReadOnly` (see [`ToolRiskTier::from_risk_tier`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRiskTier {
    /// Side-effect-free inspection or query; admitted immediately.
    ReadOnly,
    /// State-mutating action that can be rolled back; requires a pre-execution checkpoint.
    ReversibleWrite,
    /// Irreversible or high-blast-radius action; suspended until explicit HITL approval.
    Destructive,
}
impl ToolRiskTier {
    /// Canonical snake_case label for audit logs and policy diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReversibleWrite => "reversible_write",
            Self::Destructive => "destructive",
        }
    }

    /// Maps a canonical [`RiskTier`] onto the MCP-tool tier.
    ///
    /// `ClickSafe` is a non-mutating, low-impact interaction, so it is
    /// admitted like a read-only inspection at the tool boundary.
    #[must_use]
    pub const fn from_risk_tier(tier: RiskTier) -> Self {
        match tier {
            RiskTier::Read | RiskTier::ClickSafe => Self::ReadOnly,
            RiskTier::ReversibleWrite => Self::ReversibleWrite,
            RiskTier::Destructive => Self::Destructive,
        }
    }

    /// Maps this MCP-tool tier back onto the canonical [`RiskTier`].
    #[must_use]
    pub const fn to_risk_tier(self) -> RiskTier {
        match self {
            Self::ReadOnly => RiskTier::Read,
            Self::ReversibleWrite => RiskTier::ReversibleWrite,
            Self::Destructive => RiskTier::Destructive,
        }
    }
}

impl From<RiskTier> for ToolRiskTier {
    fn from(tier: RiskTier) -> Self {
        Self::from_risk_tier(tier)
    }
}

impl From<ToolRiskTier> for RiskTier {
    fn from(tier: ToolRiskTier) -> Self {
        tier.to_risk_tier()
    }
}

/// Action required by the runtime before invoking a classified tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RiskDecision {
    /// Admit directly without checkpointing or human approval.
    AllowReadOnly,
    /// Create a pre-execution checkpoint via [`CheckpointHook`] before executing.
    AllowWithCheckpoint,
    /// Suspend execution and require explicit Human-in-the-Loop approval.
    RequireApproval {
        /// Human-readable reason explaining why approval is mandatory.
        reason: String,
    },
}

/// Policy mapping tool names (exact or `prefix*` globs, optionally server-qualified as
/// `"server/tool"`) to [`ToolRiskTier`] with a strict least-privilege default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRiskMatrix {
    /// Fallback risk tier for any tool not explicitly declared in `tool_tiers`.
    /// Defaults to [`ToolRiskTier::Destructive`] (least privilege).
    #[serde(default = "default_least_privilege_tier")]
    pub default_tier: ToolRiskTier,
    /// Explicit per-tool or prefix-glob risk overrides.
    #[serde(default)]
    pub tool_tiers: BTreeMap<String, ToolRiskTier>,
}

const fn default_least_privilege_tier() -> ToolRiskTier {
    ToolRiskTier::Destructive
}

impl Default for ToolRiskMatrix {
    fn default() -> Self {
        Self::strict_default()
    }
}

impl ToolRiskMatrix {
    /// Create a strict least-privilege risk matrix where every undeclared tool defaults
    /// to [`ToolRiskTier::Destructive`].
    pub fn strict_default() -> Self {
        Self {
            default_tier: ToolRiskTier::Destructive,
            tool_tiers: BTreeMap::new(),
        }
    }

    /// Builder method registering a single tool name, `"server/tool"`, or `"prefix*"` rule.
    pub fn with_rule(mut self, pattern: impl Into<String>, tier: ToolRiskTier) -> Self {
        self.tool_tiers.insert(pattern.into(), tier);
        self
    }

    /// Register or override a risk tier rule in place.
    pub fn set_rule(&mut self, pattern: impl Into<String>, tier: ToolRiskTier) {
        self.tool_tiers.insert(pattern.into(), tier);
    }

    /// Deterministically classify `tool` on `server` using precedence:
    /// 1. Exact `"server/tool"`
    /// 2. Exact `"tool"`
    /// 3. Longest matching `"server/prefix*"`
    /// 4. Longest matching `"prefix*"`
    /// 5. `self.default_tier` (least privilege)
    pub fn classify(&self, server: &str, tool: &str) -> ToolRiskTier {
        let qualified = format!("{server}/{tool}");
        if let Some(tier) = self.tool_tiers.get(&qualified) {
            return *tier;
        }
        if let Some(tier) = self.tool_tiers.get(tool) {
            return *tier;
        }

        let mut best_qualified: Option<(usize, ToolRiskTier)> = None;
        let mut best_unqualified: Option<(usize, ToolRiskTier)> = None;

        for (pattern, tier) in &self.tool_tiers {
            let Some(prefix) = pattern.strip_suffix('*') else {
                continue;
            };
            if prefix.contains('/') {
                if qualified.starts_with(prefix)
                    && best_qualified.is_none_or(|(len, _)| prefix.len() > len)
                {
                    best_qualified = Some((prefix.len(), *tier));
                }
            } else if tool.starts_with(prefix)
                && best_unqualified.is_none_or(|(len, _)| prefix.len() > len)
            {
                best_unqualified = Some((prefix.len(), *tier));
            }
        }

        if let Some((_, tier)) = best_qualified {
            return tier;
        }
        if let Some((_, tier)) = best_unqualified {
            return tier;
        }
        self.default_tier
    }

    /// Evaluate the enforcement [`RiskDecision`] for `tool` on `server`.
    pub fn evaluate(&self, server: &str, tool: &str) -> RiskDecision {
        match self.classify(server, tool) {
            ToolRiskTier::ReadOnly => RiskDecision::AllowReadOnly,
            ToolRiskTier::ReversibleWrite => RiskDecision::AllowWithCheckpoint,
            ToolRiskTier::Destructive => RiskDecision::RequireApproval {
                reason: format!(
                    "approval_required: tool '{server}/{tool}' is classified as destructive"
                ),
            },
        }
    }
}

/// Metadata recorded when a [`CheckpointHook`] seals state before a `reversible_write` tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCheckpointRecord {
    /// Unique checkpoint identifier.
    pub checkpoint_id: Uuid,
    /// Causal trace identifier from the owning runtime task.
    pub trace_id: Uuid,
    /// Owning runtime task identifier.
    pub task_id: Uuid,
    /// Target MCP server name.
    pub server: String,
    /// Target MCP tool name.
    pub tool: String,
    /// Snapshot of tool arguments for audit/rollback reference.
    pub arguments: Value,
    /// UTC timestamp when the checkpoint was created.
    pub created_at: UtcTimestamp,
}

/// Hook invoked automatically before executing any [`ToolRiskTier::ReversibleWrite`] tool.
pub trait CheckpointHook: Send + Sync {
    /// Persist a pre-execution checkpoint and return its unique checkpoint ID.
    fn create_checkpoint(
        &self,
        trace_id: Uuid,
        task_id: Uuid,
        server: &str,
        tool: &str,
        arguments: &Value,
    ) -> Result<Uuid>;

    /// Restore state to a previously created `checkpoint_id` after a failed reversible write.
    ///
    /// Implementations must override this method. The default fails closed:
    /// silently reporting a successful rollback that never happened would let
    /// callers believe a failed reversible write was undone.
    fn rollback_checkpoint(&self, checkpoint_id: Uuid, reason: &str) -> Result<()> {
        Err(OmegaError::ExecutionBlocked(format!(
            "checkpoint rollback not implemented by this CheckpointHook              (checkpoint_id={checkpoint_id}, reason={reason:?});              implement rollback_checkpoint explicitly"
        )))
    }
}

/// Thread-safe in-memory [`CheckpointHook`] for testing and embedded runtimes.
#[derive(Debug, Default)]
pub struct InMemoryCheckpointHook {
    records: Mutex<Vec<ToolCheckpointRecord>>,
    rollbacks: Mutex<Vec<(Uuid, String)>>,
}

impl InMemoryCheckpointHook {
    /// Create an empty in-memory checkpoint hook.
    pub fn new() -> Self {
        Self::default()
    }

    /// Return all checkpoints captured so far.
    pub fn records(&self) -> Result<Vec<ToolCheckpointRecord>> {
        self.records
            .lock()
            .map(|guard| guard.clone())
            .map_err(|_| OmegaError::Persist("checkpoint hook lock poisoned".into()))
    }

    /// Return all `(checkpoint_id, reason)` rollback operations recorded so far.
    pub fn rollbacks(&self) -> Result<Vec<(Uuid, String)>> {
        self.rollbacks
            .lock()
            .map(|guard| guard.clone())
            .map_err(|_| OmegaError::Persist("checkpoint rollback lock poisoned".into()))
    }
}

impl CheckpointHook for InMemoryCheckpointHook {
    fn create_checkpoint(
        &self,
        trace_id: Uuid,
        task_id: Uuid,
        server: &str,
        tool: &str,
        arguments: &Value,
    ) -> Result<Uuid> {
        let checkpoint_id = new_uuid();
        let record = ToolCheckpointRecord {
            checkpoint_id,
            trace_id,
            task_id,
            server: server.to_string(),
            tool: tool.to_string(),
            arguments: arguments.clone(),
            created_at: now_utc(),
        };
        let mut guard = self
            .records
            .lock()
            .map_err(|_| OmegaError::Persist("checkpoint hook lock poisoned".into()))?;
        guard.push(record);
        Ok(checkpoint_id)
    }

    fn rollback_checkpoint(&self, checkpoint_id: Uuid, reason: &str) -> Result<()> {
        let mut guard = self
            .rollbacks
            .lock()
            .map_err(|_| OmegaError::Persist("checkpoint rollback lock poisoned".into()))?;
        guard.push((checkpoint_id, reason.to_string()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn undeclared_tools_default_to_destructive_least_privilege() {
        let matrix = ToolRiskMatrix::strict_default()
            .with_rule("read_*", ToolRiskTier::ReadOnly)
            .with_rule("notes/write_draft", ToolRiskTier::ReversibleWrite)
            .with_rule("github/delete_*", ToolRiskTier::Destructive);

        assert_eq!(
            matrix.classify("filesystem", "read_file"),
            ToolRiskTier::ReadOnly
        );
        assert_eq!(
            matrix.classify("notes", "write_draft"),
            ToolRiskTier::ReversibleWrite
        );
        assert_eq!(
            matrix.classify("github", "delete_branch"),
            ToolRiskTier::Destructive
        );
        // Undeclared tool falls back to Destructive (least privilege).
        assert_eq!(
            matrix.classify("shell", "exec_command"),
            ToolRiskTier::Destructive
        );
        assert!(matches!(
            matrix.evaluate("shell", "exec_command"),
            RiskDecision::RequireApproval { .. }
        ));
    }

    #[test]
    fn exact_server_qualified_rule_overrides_wildcard_prefix() {
        let matrix = ToolRiskMatrix::strict_default()
            .with_rule("write_*", ToolRiskTier::ReversibleWrite)
            .with_rule("prod_db/write_drop", ToolRiskTier::Destructive);

        assert_eq!(
            matrix.classify("notes", "write_summary"),
            ToolRiskTier::ReversibleWrite
        );
        assert_eq!(
            matrix.classify("prod_db", "write_drop"),
            ToolRiskTier::Destructive
        );
    }

    #[test]
    fn in_memory_checkpoint_hook_records_pre_execution_state() {
        let hook = InMemoryCheckpointHook::new();
        let trace_id = new_uuid();
        let task_id = new_uuid();
        let cp_id = hook
            .create_checkpoint(
                trace_id,
                task_id,
                "notes",
                "update_doc",
                &json!({"path": "daily.md"}),
            )
            .expect("create checkpoint");

        let records = hook.records().expect("list records");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].checkpoint_id, cp_id);
        assert_eq!(records[0].server, "notes");
        assert_eq!(records[0].tool, "update_doc");
    }

    /// A hook that only implements `create_checkpoint` must fail closed on
    /// rollback instead of silently reporting success (evaluation P1).
    struct CreateOnlyCheckpointHook;

    impl CheckpointHook for CreateOnlyCheckpointHook {
        fn create_checkpoint(
            &self,
            _trace_id: Uuid,
            _task_id: Uuid,
            _server: &str,
            _tool: &str,
            _arguments: &Value,
        ) -> Result<Uuid> {
            Ok(new_uuid())
        }
    }

    #[test]
    fn default_rollback_fails_closed_instead_of_reporting_success() {
        let hook = CreateOnlyCheckpointHook;
        let err = hook
            .rollback_checkpoint(new_uuid(), "test failure")
            .expect_err("default rollback must fail closed");
        assert!(
            err.to_string().contains("rollback not implemented"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn in_memory_hook_rollback_still_records() {
        let hook = InMemoryCheckpointHook::new();
        let cp_id = hook
            .create_checkpoint(
                new_uuid(),
                new_uuid(),
                "notes",
                "update_doc",
                &json!({"path": "daily.md"}),
            )
            .expect("create checkpoint");
        hook.rollback_checkpoint(cp_id, "undo write")
            .expect("explicit rollback must succeed");
        let rollbacks = hook.rollbacks().expect("list rollbacks");
        assert_eq!(rollbacks.len(), 1);
        assert_eq!(rollbacks[0].0, cp_id);
    }
}
