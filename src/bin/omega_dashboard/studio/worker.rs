//! Background execution worker, live telemetry ingestion, and follow-up helpers for `Agent Studio`.

use super::helpers::short_outcome;
use super::{
    v7_cascade, StudioJob, StudioPanelState, StudioRunFinished, MAX_LIVE_TOKEN_STREAM_BYTES,
};
use omega_cognitive_kernel::agent::{
    build_pr_summary_markdown, collect_follow_up_context, init_git_repository,
    run_repo_fix_goal_with_hooks, GoalFixOptions, PlanExecutionTraceEntry, PlanRunReport,
    RepoFixRunHooks,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

impl StudioPanelState {
    /// Initializes the currently selected non-Git directory with `git init` and a baseline
    /// commit so checkpoint rollback works immediately from the GUI.
    pub(crate) fn init_git_repo_from_studio(&mut self) -> Result<String, String> {
        let trimmed = self.repo_path.trim();
        if trimmed.is_empty() {
            return Err("Select a target directory first.".into());
        }
        let dir = PathBuf::from(trimmed);
        let branch = init_git_repository(&dir).map_err(|e| format!("{e}"))?;
        self.set_repo_path(&dir);
        self.last_status =
            format!("Initialized Git repo on branch '{branch}' with baseline commit.");
        Ok(branch)
    }

    /// Builds a follow-up refinement [`GoalFixOptions`] staying on the current working branch
    /// and attaching the recent diff/status + prior run summary as `follow_up_context`.
    pub(crate) fn build_follow_up_request(
        &self,
    ) -> Result<(PathBuf, PathBuf, GoalFixOptions), String> {
        let follow_up = self.follow_up_input.trim();
        if follow_up.is_empty() {
            return Err("Enter a follow-up refinement instruction first.".into());
        }
        let (repo_root, state_path, mut opts) = self.build_goal_request()?;
        let ctx = collect_follow_up_context(
            &repo_root,
            Some(self.objective.trim()),
            self.last_report.as_ref(),
        )
        .map_err(|e| format!("{e}"))?;
        opts.objective = follow_up.to_string();
        opts.create_branch = None; // Stay on current branch for iterative refinements.
        opts.follow_up_context = Some(ctx);
        Ok((repo_root, state_path, opts))
    }

    /// Builds and caches a ready-to-paste Markdown Pull Request summary for `last_report`.
    pub(crate) fn refresh_pr_summary(&mut self) -> Option<String> {
        let report = self.last_report.as_ref()?;
        let repo_root = PathBuf::from(self.repo_path.trim());
        let test_cmd: Vec<String> = self
            .test_cmd
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        let md = build_pr_summary_markdown(&repo_root, report, &self.objective, &test_cmd);
        self.pr_summary_markdown = Some(md.clone());
        Some(md)
    }

    fn push_live_entry(&mut self, entry: PlanExecutionTraceEntry) {
        self.live_log.push(entry);
        if self.live_log.len() > 200 {
            let drop_n = self.live_log.len() - 200;
            self.live_log.drain(0..drop_n);
        }
    }

    fn launch_worker_job(
        &mut self,
        repo_root: PathBuf,
        state_path: PathBuf,
        opts: GoalFixOptions,
        label: &str,
    ) {
        let (tx, rx) = mpsc::channel();
        let (prog_tx, progress_rx) = mpsc::channel();
        let (token_tx, token_rx) = mpsc::channel::<String>();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel_flag);
        let started_at = Instant::now();
        let goal_preview = opts.objective.clone();

        self.live_log.clear();
        self.live_token_stream.clear();
        self.live_stream_chunks = 0;
        self.live_tokens_reported = 0;
        self.live_cost_micros_reported = 0;
        self.live_phase = "starting".into();
        self.push_live_entry(PlanExecutionTraceEntry {
            node_id: "studio".into(),
            event: "started".into(),
            detail: format!("launching {label} on {}", repo_root.display()),
        });

        let exec_mode = self.v7_cascade.execution_mode;
        let max_turns = self.v7_cascade.react_max_turns;
        let mr_visual_slot = Arc::clone(&self.v7_cascade.last_multi_role);

        thread::spawn(move || {
            let run_start = Instant::now();
            let hooks = RepoFixRunHooks {
                cancel_flag: Some(worker_cancel),
                on_progress: Some(Arc::new(move |entry| {
                    let _ = prog_tx.send(entry.clone());
                })),
                on_token: Some(Arc::new(move |delta| {
                    let _ = token_tx.send(delta.to_string());
                })),
            };
            let result = match exec_mode {
                v7_cascade::StudioExecutionMode::PlanGraph => {
                    run_repo_fix_goal_with_hooks(&repo_root, &state_path, &opts, &hooks)
                        .map_err(|e| format!("{e}"))
                }
                v7_cascade::StudioExecutionMode::ReactMultiTurn => {
                    v7_cascade::run_react_as_plan_report(&repo_root, &opts, max_turns, &hooks)
                }
                v7_cascade::StudioExecutionMode::MultiRoleAudited => {
                    v7_cascade::run_multi_role_as_plan_report(
                        &repo_root,
                        &opts,
                        max_turns,
                        &hooks,
                        &mr_visual_slot,
                    )
                }
            };
            let _ = tx.send(StudioRunFinished {
                repo_root,
                state_path,
                elapsed: run_start.elapsed(),
                result,
            });
        });

        self.last_error = None;
        self.last_status = format!("Running {label} in background…");
        self.active_job = Some(StudioJob {
            started_at,
            goal_preview,
            cancel_requested: false,
            cancel_flag,
            progress_rx,
            token_rx,
            rx,
        });
    }

    /// Appends a streamed LLM token delta into the bounded UTF-8 rolling tail buffer.
    pub(crate) fn push_live_token_chunk(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.live_stream_chunks = self.live_stream_chunks.saturating_add(1);
        self.live_token_stream.push_str(chunk);
        if self.live_token_stream.len() > MAX_LIVE_TOKEN_STREAM_BYTES {
            let mut cut = self.live_token_stream.len() - MAX_LIVE_TOKEN_STREAM_BYTES;
            while cut < self.live_token_stream.len()
                && !self.live_token_stream.is_char_boundary(cut)
            {
                cut += 1;
            }
            self.live_token_stream.drain(..cut);
        }
    }

    /// Extracts active phase and live token/cost usage counters from structured trace events.
    pub(crate) fn ingest_live_progress_telemetry(&mut self, ev: &PlanExecutionTraceEntry) {
        if ev.node_id == "budget" && ev.event == "usage" {
            for part in ev.detail.split(',') {
                let trimmed = part.trim();
                if let Some(toks) = trimmed.strip_prefix("tokens=") {
                    if let Ok(parsed) = toks.trim().parse::<u64>() {
                        self.live_tokens_reported = parsed;
                    }
                } else if let Some(cost_s) = trimmed.strip_prefix("cost=$") {
                    if let Ok(dollars) = cost_s.trim().parse::<f64>() {
                        if dollars.is_finite() && dollars >= 0.0 {
                            self.live_cost_micros_reported = (dollars * 1_000_000.0).round() as u64;
                        }
                    }
                }
            }
        } else {
            self.live_phase = format!("{}:{}", ev.node_id, ev.event);
        }
    }

    pub(crate) fn start_background_run(&mut self) -> Result<(), String> {
        if self.active_job.is_some() {
            return Err("A repository fix job is already running.".into());
        }
        let (repo_root, state_path, opts) = self.build_goal_request()?;
        self.launch_worker_job(repo_root, state_path, opts, "bounded repo-fix");
        Ok(())
    }

    pub(crate) fn start_follow_up_run(&mut self) -> Result<(), String> {
        if self.active_job.is_some() {
            return Err("A repository fix job is already running.".into());
        }
        let (repo_root, state_path, opts) = self.build_follow_up_request()?;
        self.objective = opts.objective.clone();
        self.follow_up_input.clear();
        self.launch_worker_job(repo_root, state_path, opts, "follow-up refinement");
        Ok(())
    }

    /// Trips the active background run's fail-closed KillSwitch cancellation flag.
    pub(crate) fn cancel_active_run(&mut self) -> bool {
        let Some(ref mut job) = self.active_job else {
            return false;
        };
        if job.cancel_requested {
            return false;
        }
        job.cancel_requested = true;
        job.cancel_flag.store(true, Ordering::SeqCst);
        self.last_status = "KillSwitch triggered — halting at next safe boundary…".into();
        self.push_live_entry(PlanExecutionTraceEntry {
            node_id: "kill_switch".into(),
            event: "cancel_requested".into(),
            detail: "operator requested fail-closed abort; awaiting safe step boundary".into(),
        });
        true
    }

    pub(crate) fn poll_job(&mut self) -> Option<(PathBuf, PathBuf, PlanRunReport)> {
        // Drain newly streamed progress events and LLM token deltas so the HUD stays real-time.
        let mut drained = Vec::new();
        let mut token_chunks = Vec::new();
        if let Some(ref job) = self.active_job {
            while let Ok(ev) = job.progress_rx.try_recv() {
                drained.push(ev);
            }
            while let Ok(chunk) = job.token_rx.try_recv() {
                token_chunks.push(chunk);
            }
        }
        for chunk in token_chunks {
            self.push_live_token_chunk(&chunk);
        }
        for ev in drained {
            self.ingest_live_progress_telemetry(&ev);
            self.last_status = format!("[{}] {} — {}", ev.event, ev.node_id, ev.detail);
            self.push_live_entry(ev);
        }

        let finished = {
            let job = self.active_job.as_ref()?;
            match job.rx.try_recv() {
                Ok(done) => Some(done),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    self.active_job = None;
                    self.live_phase = "disconnected".into();
                    self.last_error = Some("Background worker thread exited unexpectedly.".into());
                    self.last_status = "Run failed (worker disconnected).".into();
                    return None;
                }
            }
        };

        // Drain any final progress entries & token deltas emitted just before completion.
        if let Some(job) = self.active_job.take() {
            while let Ok(ev) = job.progress_rx.try_recv() {
                self.ingest_live_progress_telemetry(&ev);
                self.push_live_entry(ev);
            }
            while let Ok(chunk) = job.token_rx.try_recv() {
                self.push_live_token_chunk(&chunk);
            }
        }
        let done = finished?;
        self.last_elapsed = Some(done.elapsed);
        self.refresh_repo_summary();

        match done.result {
            Ok(report) => {
                self.last_error = None;
                self.live_tokens_reported = report.reasoning_ledger.total_tokens;
                self.live_cost_micros_reported = report.reasoning_ledger.total_cost_micros;
                self.live_phase = short_outcome(&report.outcome).to_string();
                self.last_status = format!(
                    "Finished in {:.1}s — {} (steps={}, rollbacks={}, replans={}, tokens={})",
                    done.elapsed.as_secs_f64(),
                    short_outcome(&report.outcome),
                    report.steps_executed,
                    report.rollbacks_performed,
                    report.replans_applied,
                    report.reasoning_ledger.total_tokens,
                );
                self.last_report = Some(report.clone());
                let _ = self.refresh_pr_summary();
                Some((done.repo_root, done.state_path, report))
            }
            Err(err) => {
                self.live_phase = "failed".into();
                self.last_error = Some(err);
                self.last_status = format!("Run failed after {:.1}s.", done.elapsed.as_secs_f64());
                None
            }
        }
    }
}
