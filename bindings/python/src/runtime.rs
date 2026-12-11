use crate::error::{PyResult, PythonBindingError};
use omega_cognitive_kernel::runtime::approvals::{
    ApprovalStatus, ApprovalStore, DEFAULT_APPROVAL_TTL_SECS,
};
use omega_cognitive_kernel::runtime::{
    QueueCounts, SelfModel, SelfModelStore, TraceLog, TriggerEvent, TriggerSource,
};
use pyo3::prelude::*;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

fn json_value_to_py(py: Python<'_>, value: &Value) -> PyResult<Py<PyAny>> {
    let raw = serde_json::to_string(value).map_err(PythonBindingError::Serde)?;
    let json_mod = py
        .import("json")
        .map_err(|e| PythonBindingError::InvalidArgument(format!("import json: {e}")))?;
    let parsed = json_mod
        .call_method1("loads", (raw,))
        .map_err(|e| PythonBindingError::InvalidArgument(format!("json.loads: {e}")))?;
    Ok(parsed.unbind())
}

fn py_to_json_value(py: Python<'_>, obj: Option<&Bound<'_, PyAny>>) -> PyResult<Value> {
    let Some(bound) = obj else {
        return Ok(json!({}));
    };
    if bound.is_none() {
        return Ok(json!({}));
    }
    let json_mod = py
        .import("json")
        .map_err(|e| PythonBindingError::InvalidArgument(format!("import json: {e}")))?;
    let dumped: String = json_mod
        .call_method1("dumps", (bound,))
        .map_err(|e| PythonBindingError::InvalidArgument(format!("json.dumps payload: {e}")))?
        .extract()
        .map_err(|e| PythonBindingError::InvalidArgument(format!("extract json string: {e}")))?;
    serde_json::from_str(&dumped).map_err(PythonBindingError::Serde)
}

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn scan_dir_stats(dir: &Path) -> (usize, u64) {
    const MAX_SCAN_DEPTH: usize = 16;
    if !dir.exists() {
        return (0, 0);
    }
    let mut files = 0usize;
    let mut total_bytes = 0u64;
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    while let Some((current, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                if depth < MAX_SCAN_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if ft.is_file() {
                if let Ok(meta) = entry.metadata() {
                    files = files.saturating_add(1);
                    total_bytes = total_bytes.saturating_add(meta.len());
                }
            }
        }
    }
    (files, total_bytes)
}

fn expand_user_home(path: PathBuf) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    let Some(home_dir) = home else {
        return path;
    };
    if raw == "~" {
        return PathBuf::from(home_dir);
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return PathBuf::from(home_dir).join(rest);
    }
    path
}

fn count_non_empty_lines(path: &Path) -> usize {
    let Ok(raw) = fs::read_to_string(path) else {
        return 0;
    };
    raw.lines().filter(|l| !l.trim().is_empty()).count()
}

/// Python control plane for the autonomous Omega Agent Runtime.
///
/// Operates on the runtime `state_dir` (default `.omega-runtime`) to inject
/// daemon trigger events, query runtime/memory/trace status, and manage
/// Human-in-the-Loop (HITL) approval tickets.
#[pyclass]
pub struct RuntimeController {
    state_dir: PathBuf,
}

#[pymethods]
impl RuntimeController {
    /// Create a controller bound to `state_dir` (default `.omega-runtime`).
    #[new]
    #[pyo3(signature = (state_dir=None))]
    pub fn new(state_dir: Option<PathBuf>) -> Self {
        let raw = state_dir.unwrap_or_else(|| PathBuf::from(".omega-runtime"));
        Self {
            state_dir: expand_user_home(raw),
        }
    }

    /// Return the configured runtime state directory path.
    #[getter]
    pub fn state_dir(&self) -> String {
        self.state_dir.display().to_string()
    }

    /// Inject a trigger event into `<state_dir>/events_inbox.jsonl` for the daemon.
    ///
    /// Returns a dict containing `event_id`, `trace_id`, `topic`, `source`,
    /// `emitted_at`, and `inbox_path`.
    #[pyo3(signature = (topic, payload=None, source="python-sdk"))]
    pub fn inject_event(
        &self,
        py: Python<'_>,
        topic: &str,
        payload: Option<&Bound<'_, PyAny>>,
        source: &str,
    ) -> PyResult<Py<PyAny>> {
        let trimmed_topic = topic.trim();
        if trimmed_topic.is_empty() {
            return Err(PythonBindingError::InvalidArgument(
                "topic must not be empty".to_string(),
            ));
        }
        let payload_value = py_to_json_value(py, payload)?;
        let actor = if source.trim().is_empty() {
            "python-sdk".to_string()
        } else {
            source.trim().to_string()
        };
        let event = TriggerEvent::new(
            trimmed_topic.to_string(),
            TriggerSource::Manual { actor },
            payload_value,
        );

        ensure_private_dir(&self.state_dir).map_err(PythonBindingError::Io)?;
        let inbox_path = omega_cognitive_kernel::runtime::append_inbox_event(&self.state_dir, &event)
            .map_err(PythonBindingError::from)?;

        let out = json!({
            "event_id": event.event_id.to_string(),
            "trace_id": event.trace_id.to_string(),
            "topic": event.topic,
            "source": event.source,
            "payload": event.payload,
            "emitted_at": event.emitted_at.to_rfc3339(),
            "inbox_path": inbox_path.display().to_string(),
        });
        json_value_to_py(py, &out)
    }

    /// Return aggregated runtime daemon status, HITL approval counts, memory
    /// footprint, causal trace counts, and queued inbox events.
    pub fn status(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let status_path = self.state_dir.join("runtime_status.json");
        let daemon: Value = if status_path.exists() {
            let raw = fs::read_to_string(&status_path).map_err(PythonBindingError::Io)?;
            serde_json::from_str(&raw).map_err(PythonBindingError::Serde)?
        } else {
            Value::Null
        };

        let mut pending = 0usize;
        let mut approved = 0usize;
        let mut denied = 0usize;
        let mut expired = 0usize;
        let approvals_path = self.state_dir.join("approvals.json");
        if approvals_path.exists() {
            let store = ApprovalStore::open(&approvals_path).map_err(PythonBindingError::Kernel)?;
            let tickets = store.list(None).map_err(PythonBindingError::Kernel)?;
            for t in tickets {
                match t.status {
                    ApprovalStatus::Pending => pending += 1,
                    ApprovalStatus::Approved => approved += 1,
                    ApprovalStatus::Denied => denied += 1,
                    ApprovalStatus::Expired => expired += 1,
                }
            }
        }

        let (memory_files, memory_bytes) = scan_dir_stats(&self.state_dir.join("memory"));

        let mut traces = 0usize;
        let mut spans = 0usize;
        let trace_path = self.state_dir.join("runtime-trace.jsonl");
        if trace_path.exists() {
            let log = TraceLog::new(&trace_path);
            if let Ok(timelines) = log.list_timelines(256) {
                traces = timelines.len();
                spans = timelines.iter().map(|t| t.spans.len()).sum();
            }
        }

        let inbox_events = count_non_empty_lines(&self.state_dir.join("events_inbox.jsonl"));
        let self_model_val = match SelfModelStore::new(self.state_dir.join("self_model.json")).load()
        {
            Ok(Some(sm)) => serde_json::to_value(sm).unwrap_or(Value::Null),
            _ => Value::Null,
        };

        let snapshot = json!({
            "state_dir": self.state_dir.display().to_string(),
            "online": !daemon.is_null(),
            "daemon": daemon,
            "approvals": {
                "pending": pending,
                "approved": approved,
                "denied": denied,
                "expired": expired,
                "total": pending + approved + denied + expired,
            },
            "memory": {
                "files": memory_files,
                "total_bytes": memory_bytes,
            },
            "traces": {
                "traces": traces,
                "spans": spans,
            },
            "inbox_events": inbox_events,
            "self_model": self_model_val,
        });
        json_value_to_py(py, &snapshot)
    }

    /// Return the current deterministic `SelfAwarenessSnapshot` from `<state_dir>/self_model.json`,
    /// or synthesize a live read-only snapshot from existing trace/approval logs if not yet persisted.
    pub fn self_model(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let store = SelfModelStore::new(self.state_dir.join("self_model.json"));
        let snapshot = match store.load().map_err(PythonBindingError::Kernel)? {
            Some(existing) => existing,
            None => {
                let trace_path = self.state_dir.join("runtime-trace.jsonl");
                let trace_log = trace_path.exists().then(|| TraceLog::new(&trace_path));
                let approvals_path = self.state_dir.join("approvals.json");
                let approval_store = if approvals_path.exists() {
                    Some(ApprovalStore::open(&approvals_path).map_err(PythonBindingError::Kernel)?)
                } else {
                    None
                };
                SelfModel::refresh_from_runtime(
                    trace_log.as_ref(),
                    approval_store.as_ref(),
                    QueueCounts::default(),
                )
                .map_err(PythonBindingError::Kernel)?
            }
        };
        let val = serde_json::to_value(snapshot).map_err(PythonBindingError::Serde)?;
        json_value_to_py(py, &val)
    }

    /// Create a pending HITL approval ticket in `<state_dir>/approvals.json`.
    #[pyo3(signature = (server, tool, arguments=None, reason="destructive tool requires approval", ttl_secs=DEFAULT_APPROVAL_TTL_SECS, trace_id=None, task_id=None))]
    #[allow(clippy::too_many_arguments)]
    pub fn create_approval_ticket(
        &self,
        py: Python<'_>,
        server: &str,
        tool: &str,
        arguments: Option<&Bound<'_, PyAny>>,
        reason: &str,
        ttl_secs: u64,
        trace_id: Option<&str>,
        task_id: Option<&str>,
    ) -> PyResult<Py<PyAny>> {
        let trace_uuid = match trace_id {
            Some(raw) => Uuid::parse_str(raw.trim()).map_err(PythonBindingError::Uuid)?,
            None => Uuid::new_v4(),
        };
        let task_uuid = match task_id {
            Some(raw) => Uuid::parse_str(raw.trim()).map_err(PythonBindingError::Uuid)?,
            None => Uuid::new_v4(),
        };
        let args_value = py_to_json_value(py, arguments)?;
        ensure_private_dir(&self.state_dir).map_err(PythonBindingError::Io)?;
        let store = ApprovalStore::open(self.state_dir.join("approvals.json"))
            .map_err(PythonBindingError::Kernel)?;
        let ticket = store
            .create_ticket(
                trace_uuid, task_uuid, server, tool, args_value, reason, ttl_secs,
            )
            .map_err(PythonBindingError::Kernel)?;
        let val = serde_json::to_value(ticket).map_err(PythonBindingError::Serde)?;
        json_value_to_py(py, &val)
    }

    /// List HITL approval tickets (automatically sweeps expired TTL tickets first).
    ///
    /// Optional `status` filter: `"pending"`, `"approved"`, `"denied"`, or `"expired"`.
    #[pyo3(signature = (status=None))]
    pub fn list_approvals(&self, py: Python<'_>, status: Option<&str>) -> PyResult<Py<PyAny>> {
        let filter = match status {
            Some(raw) => Some(ApprovalStatus::parse(raw).ok_or_else(|| {
                PythonBindingError::InvalidArgument(format!(
                    "invalid approval status '{raw}'; expected pending, approved, denied, or expired"
                ))
            })?),
            None => None,
        };
        let approvals_path = self.state_dir.join("approvals.json");
        if !approvals_path.exists() {
            return json_value_to_py(py, &json!([]));
        }
        let store = ApprovalStore::open(&approvals_path).map_err(PythonBindingError::Kernel)?;
        let tickets = store.list(filter).map_err(PythonBindingError::Kernel)?;
        let val = serde_json::to_value(tickets).map_err(PythonBindingError::Serde)?;
        json_value_to_py(py, &val)
    }

    /// Approve a pending HITL approval ticket by UUID.
    #[pyo3(signature = (ticket_id, actor="python-sdk", note=None))]
    pub fn approve(
        &self,
        py: Python<'_>,
        ticket_id: &str,
        actor: &str,
        note: Option<String>,
    ) -> PyResult<Py<PyAny>> {
        let id = Uuid::parse_str(ticket_id.trim()).map_err(PythonBindingError::Uuid)?;
        let store = ApprovalStore::open(self.state_dir.join("approvals.json"))
            .map_err(PythonBindingError::Kernel)?;
        let updated = store
            .approve(id, actor, note)
            .map_err(PythonBindingError::Kernel)?;
        let val = serde_json::to_value(updated).map_err(PythonBindingError::Serde)?;
        json_value_to_py(py, &val)
    }

    /// Deny a pending HITL approval ticket by UUID.
    #[pyo3(signature = (ticket_id, actor="python-sdk", note=None))]
    pub fn deny(
        &self,
        py: Python<'_>,
        ticket_id: &str,
        actor: &str,
        note: Option<String>,
    ) -> PyResult<Py<PyAny>> {
        let id = Uuid::parse_str(ticket_id.trim()).map_err(PythonBindingError::Uuid)?;
        let store = ApprovalStore::open(self.state_dir.join("approvals.json"))
            .map_err(PythonBindingError::Kernel)?;
        let updated = store
            .deny(id, actor, note)
            .map_err(PythonBindingError::Kernel)?;
        let val = serde_json::to_value(updated).map_err(PythonBindingError::Serde)?;
        json_value_to_py(py, &val)
    }
}
