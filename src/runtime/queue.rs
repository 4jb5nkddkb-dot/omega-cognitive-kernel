//! Task queue abstraction and in-memory implementation for the autonomous runtime.

use crate::error::{OmegaError, Result};
use crate::now_utc;
use crate::runtime::types::{BudgetUsage, TaskRecord, TaskStatus};
use std::sync::Mutex;
use uuid::Uuid;

/// Persistent or in-memory queue backing the autonomous runtime scheduler.
pub trait TaskQueue: Send + Sync {
    /// Insert a new task into the queue. Fails if `task.task_id` already exists.
    fn enqueue(&self, task: TaskRecord) -> Result<()>;

    /// Atomically claim the highest-priority (FIFO on tie) [`TaskStatus::Queued`] task,
    /// transitioning it to [`TaskStatus::Running`] and incrementing `attempts`.
    fn claim_next(&self) -> Result<Option<TaskRecord>>;

    /// Look up a task by its identifier.
    fn get(&self, task_id: Uuid) -> Result<Option<TaskRecord>>;

    /// Update a task's status, cumulative [`BudgetUsage`], and optional error message.
    fn update_status(
        &self,
        task_id: Uuid,
        status: TaskStatus,
        usage: BudgetUsage,
        last_error: Option<String>,
    ) -> Result<()>;

    /// Crash-recovery hook: move any [`TaskStatus::Running`] tasks left behind by an
    /// interrupted daemon back to [`TaskStatus::Queued`] and return how many were recovered.
    fn recover_interrupted(&self) -> Result<usize>;

    /// List tasks currently in `status`, ordered by priority descending then creation time ascending.
    fn list_by_status(&self, status: TaskStatus, limit: usize) -> Result<Vec<TaskRecord>>;

    /// Count tasks currently in `status`.
    fn count_by_status(&self, status: TaskStatus) -> Result<usize>;

    /// Persist or clear a serialized runner checkpoint on `task_id` (used across HITL suspension).
    fn save_resume_checkpoint(
        &self,
        _task_id: Uuid,
        _checkpoint: Option<serde_json::Value>,
    ) -> Result<()> {
        Ok(())
    }

    /// Prune older terminal (`completed`, `failed`, `tripped`) tasks while keeping up to
    /// `retain_recent` most-recent terminal records so 7x24 queues stay bounded.
    fn prune_terminal_tasks(&self, _retain_recent: usize) -> Result<usize> {
        Ok(0)
    }
}

/// Thread-safe in-memory [`TaskQueue`] suitable for tests and ephemeral runs.
#[derive(Debug, Default)]
pub struct InMemoryTaskQueue {
    tasks: Mutex<Vec<TaskRecord>>,
}

impl InMemoryTaskQueue {
    /// Create an empty in-memory task queue.
    pub fn new() -> Self {
        Self::default()
    }
}

impl TaskQueue for InMemoryTaskQueue {
    fn enqueue(&self, task: TaskRecord) -> Result<()> {
        let mut guard = self
            .tasks
            .lock()
            .map_err(|_| OmegaError::Persist("in-memory task queue lock poisoned".into()))?;
        if guard
            .iter()
            .any(|existing| existing.task_id == task.task_id)
        {
            return Err(OmegaError::Persist(format!(
                "runtime task {} already exists",
                task.task_id
            )));
        }
        guard.push(task);
        Ok(())
    }

    fn claim_next(&self) -> Result<Option<TaskRecord>> {
        let mut guard = self
            .tasks
            .lock()
            .map_err(|_| OmegaError::Persist("in-memory task queue lock poisoned".into()))?;
        let best_idx = guard
            .iter()
            .enumerate()
            .filter(|(_, task)| task.status == TaskStatus::Queued)
            .min_by(|(idx_a, a), (idx_b, b)| {
                b.priority
                    .cmp(&a.priority)
                    .then_with(|| a.created_at.cmp(&b.created_at))
                    .then_with(|| idx_a.cmp(idx_b))
            })
            .map(|(idx, _)| idx);

        let Some(idx) = best_idx else {
            return Ok(None);
        };
        let task = &mut guard[idx];
        task.status = TaskStatus::Running;
        task.attempts = task.attempts.saturating_add(1);
        task.updated_at = now_utc();
        Ok(Some(task.clone()))
    }

    fn get(&self, task_id: Uuid) -> Result<Option<TaskRecord>> {
        let guard = self
            .tasks
            .lock()
            .map_err(|_| OmegaError::Persist("in-memory task queue lock poisoned".into()))?;
        Ok(guard.iter().find(|task| task.task_id == task_id).cloned())
    }

    fn update_status(
        &self,
        task_id: Uuid,
        status: TaskStatus,
        usage: BudgetUsage,
        last_error: Option<String>,
    ) -> Result<()> {
        let mut guard = self
            .tasks
            .lock()
            .map_err(|_| OmegaError::Persist("in-memory task queue lock poisoned".into()))?;
        let task = guard
            .iter_mut()
            .find(|task| task.task_id == task_id)
            .ok_or_else(|| OmegaError::Persist(format!("runtime task {task_id} not found")))?;
        task.status = status;
        task.usage = usage;
        task.last_error = last_error;
        task.updated_at = now_utc();
        Ok(())
    }

    fn save_resume_checkpoint(
        &self,
        task_id: Uuid,
        checkpoint: Option<serde_json::Value>,
    ) -> Result<()> {
        let mut guard = self
            .tasks
            .lock()
            .map_err(|_| OmegaError::Persist("in-memory task queue lock poisoned".into()))?;
        let task = guard
            .iter_mut()
            .find(|task| task.task_id == task_id)
            .ok_or_else(|| OmegaError::Persist(format!("runtime task {task_id} not found")))?;
        task.resume_checkpoint = checkpoint;
        task.updated_at = now_utc();
        Ok(())
    }

    fn recover_interrupted(&self) -> Result<usize> {
        let mut guard = self
            .tasks
            .lock()
            .map_err(|_| OmegaError::Persist("in-memory task queue lock poisoned".into()))?;
        let now = now_utc();
        let mut recovered = 0usize;
        for task in guard.iter_mut() {
            if task.status == TaskStatus::Running {
                task.status = TaskStatus::Queued;
                task.updated_at = now;
                recovered += 1;
            }
        }
        Ok(recovered)
    }

    fn list_by_status(&self, status: TaskStatus, limit: usize) -> Result<Vec<TaskRecord>> {
        let guard = self
            .tasks
            .lock()
            .map_err(|_| OmegaError::Persist("in-memory task queue lock poisoned".into()))?;
        let mut matched: Vec<(usize, TaskRecord)> = guard
            .iter()
            .enumerate()
            .filter(|(_, task)| task.status == status)
            .map(|(idx, task)| (idx, task.clone()))
            .collect();
        matched.sort_by(|(idx_a, a), (idx_b, b)| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| idx_a.cmp(idx_b))
        });
        Ok(matched
            .into_iter()
            .take(limit)
            .map(|(_, task)| task)
            .collect())
    }

    fn count_by_status(&self, status: TaskStatus) -> Result<usize> {
        let guard = self
            .tasks
            .lock()
            .map_err(|_| OmegaError::Persist("in-memory task queue lock poisoned".into()))?;
        Ok(guard.iter().filter(|task| task.status == status).count())
    }

    fn prune_terminal_tasks(&self, retain_recent: usize) -> Result<usize> {
        let mut guard = self
            .tasks
            .lock()
            .map_err(|_| OmegaError::Persist("in-memory task queue lock poisoned".into()))?;
        let terminal_total = guard.iter().filter(|t| t.status.is_terminal()).count();
        if terminal_total <= retain_recent {
            return Ok(0);
        }
        let mut to_remove = terminal_total - retain_recent;
        let mut pruned = 0usize;
        guard.retain(|task| {
            if to_remove > 0 && task.status.is_terminal() {
                to_remove -= 1;
                pruned += 1;
                false
            } else {
                true
            }
        });
        Ok(pruned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::types::{StepBudget, TriggerEvent, TriggerSource};
    use serde_json::json;

    #[test]
    fn priority_claim_and_crash_recovery_work() {
        let queue = InMemoryTaskQueue::new();
        let low = TaskRecord::from_event(
            &TriggerEvent::new("routine", TriggerSource::Heartbeat, json!({})),
            StepBudget::default(),
            1,
        );
        let high = TaskRecord::from_event(
            &TriggerEvent::new("alert", TriggerSource::Heartbeat, json!({})),
            StepBudget::default(),
            10,
        );
        queue.enqueue(low.clone()).expect("enqueue low");
        queue.enqueue(high.clone()).expect("enqueue high");

        let claimed = queue.claim_next().expect("claim").expect("high task");
        assert_eq!(claimed.task_id, high.task_id);
        assert_eq!(claimed.status, TaskStatus::Running);
        assert_eq!(claimed.attempts, 1);

        // Simulate daemon crash while `high` is still Running.
        let recovered = queue.recover_interrupted().expect("recover");
        assert_eq!(recovered, 1);
        assert_eq!(queue.count_by_status(TaskStatus::Queued).expect("count"), 2);

        let reclaimed = queue.claim_next().expect("reclaim").expect("high again");
        assert_eq!(reclaimed.task_id, high.task_id);
        assert_eq!(reclaimed.attempts, 2);
    }

    #[test]
    fn prune_terminal_tasks_keeps_active_and_recent_terminal_records() {
        let queue = InMemoryTaskQueue::new();
        for i in 0..4 {
            let task = TaskRecord::from_event(
                &TriggerEvent::new(format!("hb.{i}"), TriggerSource::Heartbeat, json!({})),
                StepBudget::default(),
                0,
            );
            let id = task.task_id;
            queue.enqueue(task).expect("enqueue");
            queue
                .update_status(id, TaskStatus::Completed, BudgetUsage::default(), None)
                .expect("complete");
        }
        let active = TaskRecord::from_event(
            &TriggerEvent::new("active", TriggerSource::Heartbeat, json!({})),
            StepBudget::default(),
            1,
        );
        queue.enqueue(active).expect("enqueue active");

        let pruned = queue.prune_terminal_tasks(2).expect("prune");
        assert_eq!(pruned, 2);
        assert_eq!(
            queue
                .count_by_status(TaskStatus::Completed)
                .expect("completed"),
            2
        );
        assert_eq!(
            queue.count_by_status(TaskStatus::Queued).expect("queued"),
            1
        );
    }
}
