//! Durable request/response journal for external closed-loop steps.

use super::ControlDirective;
use crate::error::{OmegaError, Result};
use crate::persist::{FileStateStore, KernelSnapshot, StateStore};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

const RECORD_VERSION: u32 = 1;
const MAX_RECORD_BYTES: usize = 4 * 1024 * 1024;
const MAX_JOURNAL_BYTES: usize = 5 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ExternalReplay {
    pub(super) request_digest: String,
    pub(super) context_digest: String,
    pub(super) directive: ControlDirective,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ExternalCommitStatus {
    Prepared,
    Responded,
    SnapshotCommitted,
    Committed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ExternalCommitRecord {
    version: u32,
    step_id: u64,
    request_digest: String,
    context_digest: String,
    status: ExternalCommitStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replay: Option<ExternalReplay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_snapshot_digest: Option<String>,
    #[serde(default)]
    previous_snapshot_exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot_digest: Option<String>,
}

pub(super) fn recover(
    state_path: &Path,
    step_id: u64,
    request_digest: &str,
    context_digest: &str,
) -> Result<(Option<ExternalReplay>, bool)> {
    let records = read(state_path, step_id)?;
    if records.is_empty() {
        return Ok((None, false));
    }

    let responded_idx = records
        .iter()
        .rposition(|r| r.status == ExternalCommitStatus::Responded);
    let Some(responded_idx) = responded_idx else {
        let last = &records[records.len() - 1];
        if last.status == ExternalCommitStatus::Prepared {
            return Err(OmegaError::ExternalStepCommitIncomplete {
                step_id,
                stage: String::from(
                    "the step was prepared but no response was committed; reconcile its outcome before retrying",
                ),
            });
        }
        return Err(OmegaError::Persist(String::from(
            "external journal has no responded record with directive",
        )));
    };

    let responded = &records[responded_idx];
    let prepared = &records[0];

    if responded.request_digest != request_digest {
        return Err(OmegaError::ExecutionBlocked(format!(
            "external step ID {step_id} is bound to different telemetry in its durable journal"
        )));
    }
    if responded.context_digest != context_digest {
        return Err(OmegaError::Config(format!(
            "external step ID {step_id} was recovered under different control settings"
        )));
    }

    let replay = responded.replay.clone().ok_or_else(|| {
        OmegaError::Persist(String::from(
            "external journal response is missing its directive",
        ))
    })?;
    if replay.request_digest != responded.request_digest
        || replay.context_digest != responded.context_digest
    {
        return Err(OmegaError::Persist(String::from(
            "external journal response and commit marker disagree",
        )));
    }
    validate_replay(&replay, request_digest, context_digest)?;
    if replay.directive.step_id != step_id {
        return Err(OmegaError::Persist(String::from(
            "external journal response has a mismatched step ID",
        )));
    }

    let current = FileStateStore::new(state_path).load_snapshot()?;
    let current_digest = current.as_ref().map(snapshot_digest).transpose()?;

    let last_record = &records[records.len() - 1];
    let has_snapshot_committed = records
        .iter()
        .any(|r| r.status == ExternalCommitStatus::SnapshotCommitted);
    let is_fully_committed = last_record.status == ExternalCommitStatus::Committed;

    if !has_snapshot_committed
        && (current.is_none() && !prepared.previous_snapshot_exists
            || current_digest == prepared.previous_snapshot_digest)
    {
        return Err(OmegaError::ExternalStepCommitIncomplete {
            step_id,
            stage: String::from(
                "the response exists but the snapshot was not saved; reconcile before retrying",
            ),
        });
    }

    if current_digest != responded.snapshot_digest {
        if is_fully_committed {
            return Ok((Some(replay), false));
        }
        return Err(OmegaError::ExternalStepCommitIncomplete {
            step_id,
            stage: String::from(
                "the current snapshot differs from the recorded response; manual reconciliation is required",
            ),
        });
    }

    let needs_finish = !is_fully_committed;
    Ok((Some(replay), needs_finish))
}

pub(super) fn finish_recovery(
    state_path: &Path,
    step_id: u64,
    replay: &ExternalReplay,
) -> Result<()> {
    for status in [
        ExternalCommitStatus::SnapshotCommitted,
        ExternalCommitStatus::Committed,
    ] {
        append(
            state_path,
            &ExternalCommitRecord::marker(step_id, replay, status),
        )?;
    }
    Ok(())
}
pub(super) fn digest<T: Serialize>(domain: &str, step_id: u64, value: &T) -> Result<String> {
    let encoded = serde_json::to_vec(value)
        .map_err(|error| OmegaError::Config(format!("external {domain} encoding: {error}")))?;
    if encoded.len() > 256 * 1024 {
        return Err(OmegaError::Config(format!(
            "external {domain} payload exceeds the 256 KiB limit"
        )));
    }
    let mut payload = Vec::with_capacity(domain.len() + encoded.len() + 32);
    payload.extend_from_slice(b"omega-external-step-v1\0");
    payload.extend_from_slice(domain.as_bytes());
    payload.push(0);
    payload.extend_from_slice(&step_id.to_be_bytes());
    payload.extend_from_slice(&encoded);
    Ok(crate::safety::crypto::hex_encode(
        &crate::safety::crypto::sha256(&payload),
    ))
}

fn snapshot_digest(snapshot: &KernelSnapshot) -> Result<String> {
    digest("snapshot", 0, snapshot)
        .map_err(|error| OmegaError::Persist(format!("external snapshot digest: {error}")))
}

pub(super) fn validate_replay(
    replay: &ExternalReplay,
    request_digest: &str,
    context_digest: &str,
) -> Result<()> {
    if replay.request_digest != request_digest {
        return Err(OmegaError::ExecutionBlocked(String::from(
            "external step ID was already used with different telemetry",
        )));
    }
    if replay.context_digest != context_digest {
        return Err(OmegaError::Config(String::from(
            "external step cannot be replayed under different control settings",
        )));
    }
    Ok(())
}

impl ExternalCommitRecord {
    pub(super) fn set_previous_snapshot_exists(&mut self, exists: bool) {
        self.previous_snapshot_exists = exists;
    }

    pub(super) fn prepared(
        step_id: u64,
        request_digest: String,
        context_digest: String,
        previous_snapshot: &KernelSnapshot,
    ) -> Result<Self> {
        Ok(Self {
            version: RECORD_VERSION,
            step_id,
            request_digest,
            context_digest,
            status: ExternalCommitStatus::Prepared,
            replay: None,
            previous_snapshot_digest: Some(snapshot_digest(previous_snapshot)?),
            previous_snapshot_exists: true,
            snapshot_digest: None,
        })
    }

    pub(super) fn responded(
        step_id: u64,
        request_digest: String,
        context_digest: String,
        replay: ExternalReplay,
        snapshot: &KernelSnapshot,
    ) -> Result<Self> {
        Ok(Self {
            version: RECORD_VERSION,
            step_id,
            request_digest,
            context_digest,
            status: ExternalCommitStatus::Responded,
            replay: Some(replay),
            previous_snapshot_digest: None,
            previous_snapshot_exists: false,
            snapshot_digest: Some(snapshot_digest(snapshot)?),
        })
    }

    pub(super) fn marker(
        step_id: u64,
        replay: &ExternalReplay,
        status: ExternalCommitStatus,
    ) -> Self {
        Self {
            version: RECORD_VERSION,
            step_id,
            request_digest: replay.request_digest.clone(),
            context_digest: replay.context_digest.clone(),
            status,
            replay: None,
            previous_snapshot_digest: None,
            previous_snapshot_exists: false,
            snapshot_digest: None,
        }
    }
}

fn journal_path(state_path: &Path, step_id: u64) -> PathBuf {
    let parent = state_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = state_path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_else(|| "state".into());
    parent
        .join(format!("{name}.external-journal"))
        .join(format!("{step_id}.jsonl"))
}

pub(super) fn append(state_path: &Path, record: &ExternalCommitRecord) -> Result<()> {
    let path = journal_path(state_path, record.step_id);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    crate::private_fs::create_dir_all(parent)
        .map_err(|error| OmegaError::Persist(format!("external journal directory: {error}")))?;
    let line = serde_json::to_string(record)
        .map_err(|error| OmegaError::Persist(format!("external journal encode: {error}")))?;
    if line.len() > MAX_RECORD_BYTES {
        return Err(OmegaError::Persist(String::from(
            "external journal record exceeds the 4 MiB limit",
        )));
    }
    let mut file = crate::private_fs::open_options()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|error| OmegaError::Persist(format!("external journal open: {error}")))?;
    writeln!(file, "{line}")
        .map_err(|error| OmegaError::Persist(format!("external journal write: {error}")))?;
    file.sync_data()
        .map_err(|error| OmegaError::Persist(format!("external journal sync: {error}")))
}

fn read(state_path: &Path, step_id: u64) -> Result<Vec<ExternalCommitRecord>> {
    let path = journal_path(state_path, step_id);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let data = std::fs::read_to_string(&path)
        .map_err(|error| OmegaError::Persist(format!("external journal read: {error}")))?;
    if data.len() > MAX_JOURNAL_BYTES || data.is_empty() || !data.ends_with('\n') {
        return Err(OmegaError::Persist(format!(
            "external journal {} is empty, oversized, or incomplete",
            path.display()
        )));
    }
    let mut records = Vec::new();
    for (index, line) in data.lines().enumerate() {
        let record: ExternalCommitRecord = serde_json::from_str(line).map_err(|error| {
            OmegaError::Persist(format!(
                "malformed external journal {} at line {}: {error}",
                path.display(),
                index + 1
            ))
        })?;
        if record.version != RECORD_VERSION || record.step_id != step_id {
            return Err(OmegaError::Persist(format!(
                "external journal {} has an unsupported version or mismatched step ID",
                path.display()
            )));
        }
        records.push(record);
    }
    if records.first().map(|record| record.status) != Some(ExternalCommitStatus::Prepared) {
        return Err(OmegaError::Persist(String::from(
            "external journal must start with a prepared record",
        )));
    }
    if records
        .iter()
        .skip(1)
        .any(|record| record.previous_snapshot_digest.is_some())
        || records
            .iter()
            .filter(|record| record.status == ExternalCommitStatus::Responded)
            .count()
            != usize::from(records.len() > 1)
    {
        return Err(OmegaError::Persist(String::from(
            "external journal has an invalid snapshot or response sequence",
        )));
    }
    for pair in records.windows(2) {
        let valid = matches!(
            (pair[0].status, pair[1].status),
            (
                ExternalCommitStatus::Prepared,
                ExternalCommitStatus::Responded
            ) | (
                ExternalCommitStatus::Responded,
                ExternalCommitStatus::SnapshotCommitted
            ) | (
                ExternalCommitStatus::SnapshotCommitted,
                ExternalCommitStatus::Committed
            )
        );
        if !valid {
            return Err(OmegaError::Persist(String::from(
                "external journal has an invalid state transition",
            )));
        }
    }
    if records.windows(2).any(|pair| {
        pair[0].request_digest != pair[1].request_digest
            || pair[0].context_digest != pair[1].context_digest
    }) {
        return Err(OmegaError::Persist(String::from(
            "external journal changes its request or context digest",
        )));
    }
    Ok(records)
}
