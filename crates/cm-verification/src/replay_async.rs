//! Phase 5 — abstract-state replay for the async-lifecycle contract.
//!
//! Mirrors `tla/AsyncLifecycle.tla` as a Rust state machine so
//! TLC counterexamples and hand-authored async scenarios replay
//! deterministically. Covers one component's task lifecycle; the
//! cross-component async surface is a follow-on when
//! `wasmcm-runtime`'s async seam stabilizes.

use std::collections::BTreeMap;

use crate::trace::{CanonicalTrace, ExpectedOutcome, TraceStep};

/// Observable state of one task.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum TaskState {
    /// Not yet created.
    Idle,
    /// `CreateTask` fired; parent must have been running.
    Created,
    /// Scheduler has made the task runnable.
    Runnable,
    /// Task is executing wasm.
    Running,
    /// Waiting on an outstanding host call.
    Suspended,
    /// Task finished normally.
    Completed,
    /// Task was cancelled and observed the cancel.
    Cancelled,
    /// Task reached a failure terminal.
    Failed,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum CancelState {
    None,
    Requested,
    Observed,
}

/// Replay world for an async-lifecycle scenario.
#[derive(Debug)]
pub struct AsyncWorld {
    tasks: BTreeMap<String, TaskRow>,
    root: Option<String>,
}

#[derive(Debug, Clone)]
struct TaskRow {
    state: TaskState,
    cancel: CancelState,
    has_outstanding: bool,
    parent: Option<String>,
}

impl Default for AsyncWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl AsyncWorld {
    /// Construct an empty world (no tasks declared).
    #[must_use]
    pub fn new() -> Self {
        Self {
            tasks: BTreeMap::new(),
            root: None,
        }
    }

    /// Nominate the root task. All non-root tasks implicitly have
    /// the root as their parent — the model abstracts to a flat
    /// spawn graph (see `contracts/async-lifecycle.md`).
    pub fn set_root(&mut self, name: impl Into<String>) {
        self.root = Some(name.into());
    }

    /// Read-only accessor for a task's current state.
    #[must_use]
    pub fn state_of(&self, t: &str) -> Option<TaskState> {
        self.tasks.get(t).map(|r| r.state)
    }

    /// Replay a canonical trace against the world.
    ///
    /// # Errors
    ///
    /// Returns [`AsyncReplayFailure`] on the first expectation
    /// mismatch, unknown operation, or missing argument.
    pub fn replay(&mut self, trace: &CanonicalTrace) -> Result<usize, AsyncReplayFailure> {
        for step in &trace.steps {
            self.step(step)?;
        }
        Ok(trace.steps.len())
    }

    fn step(&mut self, step: &TraceStep) -> Result<(), AsyncReplayFailure> {
        let outcome = match step.operation.as_str() {
            "CreateTask" => self.op_create(step),
            "MakeRunnable" => self.op_make_runnable(step),
            "BeginRun" => self.op_begin_run(step),
            "IssueHostCall" => self.op_issue_host_call(step),
            "Suspend" => self.op_suspend(step),
            "ReceiveHostReturn" => self.op_recv(step),
            "Resume" => self.op_resume(step),
            "RequestCancel" => self.op_request_cancel(step),
            "ObserveCancel" => self.op_observe_cancel(step),
            "Complete" => self.op_complete(step),
            "Fail" => self.op_fail(step),
            "Finalize" => self.op_finalize(step),
            other => {
                return Err(AsyncReplayFailure::UnknownOperation {
                    step_index: step.index as usize,
                    operation: other.to_string(),
                });
            }
        }?;
        assert_expected(step, outcome)
    }

    fn row_mut_or_create(&mut self, name: &str) -> &mut TaskRow {
        let parent = if Some(name.to_string()) == self.root {
            None
        } else {
            self.root.clone()
        };
        self.tasks.entry(name.to_string()).or_insert(TaskRow {
            state: TaskState::Idle,
            cancel: CancelState::None,
            has_outstanding: false,
            parent,
        })
    }

    fn op_create(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        // Parent must be running (unless this task IS the root).
        let needs_parent_running = {
            let row = self.row_mut_or_create(&t);
            row.parent.clone()
        };
        if let Some(parent) = needs_parent_running {
            let parent_running = matches!(
                self.tasks.get(&parent).map(|r| r.state),
                Some(TaskState::Running)
            );
            if !parent_running {
                return Ok(Outcome::Rejected("ParentNotRunning"));
            }
        }
        let row = self.tasks.get_mut(&t).expect("row exists");
        if row.state != TaskState::Idle {
            return Ok(Outcome::Rejected("NotIdle"));
        }
        row.state = TaskState::Created;
        Ok(Outcome::Succeeded)
    }

    fn op_make_runnable(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        self.transition(step, TaskState::Created, TaskState::Runnable, "NotCreated")
    }

    fn op_begin_run(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        self.transition(step, TaskState::Runnable, TaskState::Running, "NotRunnable")
    }

    fn op_issue_host_call(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        let row = self.row_mut_or_create(&t);
        if row.state != TaskState::Running {
            return Ok(Outcome::Rejected("NotRunning"));
        }
        if row.has_outstanding {
            return Ok(Outcome::Rejected("AlreadyPending"));
        }
        row.has_outstanding = true;
        Ok(Outcome::Succeeded)
    }

    fn op_suspend(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        let row = self.row_mut_or_create(&t);
        if row.state != TaskState::Running {
            return Ok(Outcome::Rejected("NotRunning"));
        }
        if !row.has_outstanding {
            return Ok(Outcome::Rejected("NoOutstandingCall"));
        }
        row.state = TaskState::Suspended;
        Ok(Outcome::Succeeded)
    }

    fn op_recv(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        let row = self.row_mut_or_create(&t);
        if !matches!(row.state, TaskState::Running | TaskState::Suspended) {
            return Ok(Outcome::Rejected("NotActive"));
        }
        if !row.has_outstanding {
            return Ok(Outcome::Rejected("NoOutstandingCall"));
        }
        row.has_outstanding = false;
        Ok(Outcome::Succeeded)
    }

    fn op_resume(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        let row = self.row_mut_or_create(&t);
        if row.state != TaskState::Suspended {
            return Ok(Outcome::Rejected("NotSuspended"));
        }
        if row.has_outstanding {
            return Ok(Outcome::Rejected("StillPending"));
        }
        row.state = TaskState::Running;
        Ok(Outcome::Succeeded)
    }

    fn op_request_cancel(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        let row = self.row_mut_or_create(&t);
        if !matches!(
            row.state,
            TaskState::Created | TaskState::Runnable | TaskState::Running | TaskState::Suspended
        ) {
            return Ok(Outcome::Rejected("NotActive"));
        }
        if row.cancel != CancelState::None {
            return Ok(Outcome::Rejected("AlreadyRequested"));
        }
        row.cancel = CancelState::Requested;
        Ok(Outcome::Succeeded)
    }

    fn op_observe_cancel(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        let row = self.row_mut_or_create(&t);
        if !matches!(row.state, TaskState::Running | TaskState::Suspended) {
            return Ok(Outcome::Rejected("NotRunning"));
        }
        if row.cancel != CancelState::Requested {
            return Ok(Outcome::Rejected("NotRequested"));
        }
        row.state = TaskState::Cancelled;
        row.cancel = CancelState::Observed;
        Ok(Outcome::Succeeded)
    }

    fn op_complete(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        let row = self.row_mut_or_create(&t);
        if row.state != TaskState::Running {
            return Ok(Outcome::Rejected("NotRunning"));
        }
        if row.has_outstanding {
            return Ok(Outcome::Rejected("StillPending"));
        }
        if row.cancel == CancelState::Requested {
            return Ok(Outcome::Rejected("CancelRequestedBeforeComplete"));
        }
        row.state = TaskState::Completed;
        Ok(Outcome::Succeeded)
    }

    fn op_fail(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        let row = self.row_mut_or_create(&t);
        if row.state != TaskState::Running {
            return Ok(Outcome::Rejected("NotRunning"));
        }
        row.state = TaskState::Failed;
        Ok(Outcome::Succeeded)
    }

    fn op_finalize(&mut self, step: &TraceStep) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        if !self.tasks.contains_key(&t) {
            return Ok(Outcome::Rejected("Unknown"));
        }
        if !matches!(
            self.tasks.get(&t).map(|r| r.state),
            Some(TaskState::Completed | TaskState::Cancelled | TaskState::Failed)
        ) {
            return Ok(Outcome::Rejected("NotTerminal"));
        }
        if self.tasks[&t].has_outstanding {
            return Ok(Outcome::Rejected("StillPending"));
        }
        // All children must be terminal or idle.
        for (name, row) in &self.tasks {
            if row.parent.as_deref() == Some(t.as_str())
                && !matches!(
                    row.state,
                    TaskState::Idle
                        | TaskState::Completed
                        | TaskState::Cancelled
                        | TaskState::Failed
                )
            {
                let _ = name;
                return Ok(Outcome::Rejected("ChildStillActive"));
            }
        }
        let row = self.tasks.get_mut(&t).unwrap();
        row.state = TaskState::Idle;
        row.cancel = CancelState::None;
        Ok(Outcome::Succeeded)
    }

    fn transition(
        &mut self,
        step: &TraceStep,
        from: TaskState,
        to: TaskState,
        trap: &'static str,
    ) -> Result<Outcome, AsyncReplayFailure> {
        let t = arg_str(step, "t")?;
        let row = self.row_mut_or_create(&t);
        if row.state != from {
            return Ok(Outcome::Rejected(trap));
        }
        row.state = to;
        Ok(Outcome::Succeeded)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Succeeded,
    Rejected(&'static str),
}

/// Why a replay failed.
#[derive(Debug, thiserror::Error)]
pub enum AsyncReplayFailure {
    /// Observed outcome disagrees with the trace's expectation.
    #[error("step {step_index}: expected {expected}, got {actual}")]
    Mismatch {
        /// Step index.
        step_index: usize,
        /// Expected label.
        expected: String,
        /// Actual label.
        actual: String,
    },
    /// Operation outside the async-replay vocabulary.
    #[error("step {step_index}: unknown operation `{operation}`")]
    UnknownOperation {
        /// Step index.
        step_index: usize,
        /// The operation name.
        operation: String,
    },
    /// Required argument missing or wrong type.
    #[error("step {step_index}: argument `{name}` missing or not a string")]
    BadArgument {
        /// Step index.
        step_index: usize,
        /// Argument name.
        name: String,
    },
}

fn arg_str(step: &TraceStep, name: &str) -> Result<String, AsyncReplayFailure> {
    match step.arguments.get(name) {
        Some(serde_json::Value::String(s)) => Ok(s.clone()),
        _ => Err(AsyncReplayFailure::BadArgument {
            step_index: step.index as usize,
            name: name.to_string(),
        }),
    }
}

fn assert_expected(step: &TraceStep, outcome: Outcome) -> Result<(), AsyncReplayFailure> {
    match (&step.expected, &outcome) {
        (None, _) => Ok(()),
        (Some(ExpectedOutcome::Succeeded), Outcome::Succeeded) => Ok(()),
        (Some(ExpectedOutcome::Rejected { trap }), Outcome::Rejected(actual)) if trap == actual => {
            Ok(())
        }
        (Some(ExpectedOutcome::Succeeded), Outcome::Rejected(trap)) => {
            Err(AsyncReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: "success".to_string(),
                actual: format!("rejected: {trap}"),
            })
        }
        (Some(ExpectedOutcome::Rejected { trap: e }), Outcome::Rejected(a)) => {
            Err(AsyncReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: format!("rejected: {e}"),
                actual: format!("rejected: {a}"),
            })
        }
        (Some(ExpectedOutcome::Rejected { trap: e }), Outcome::Succeeded) => {
            Err(AsyncReplayFailure::Mismatch {
                step_index: step.index as usize,
                expected: format!("rejected: {e}"),
                actual: "success".to_string(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::{CanonicalTrace, TraceResult};
    use std::collections::BTreeMap;

    fn step(i: u32, op: &str, args: &[(&str, &str)], e: Option<ExpectedOutcome>) -> TraceStep {
        let mut m = BTreeMap::new();
        for (k, v) in args {
            m.insert((*k).to_string(), serde_json::json!(v));
        }
        TraceStep {
            index: i,
            operation: op.to_string(),
            arguments: m,
            expected: e,
        }
    }

    fn trace(steps: Vec<TraceStep>) -> CanonicalTrace {
        CanonicalTrace {
            schema_version: 1,
            model: "cm.async-lifecycle".into(),
            model_version: 1,
            configuration: "ad-hoc".into(),
            result: TraceResult::Scenario,
            violated_property: None,
            steps,
        }
    }

    #[test]
    fn root_task_lifecycle_completes_cleanly() {
        let mut w = AsyncWorld::new();
        w.set_root("t0");
        let t = trace(vec![
            step(
                0,
                "CreateTask",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "MakeRunnable",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "BeginRun",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                3,
                "Complete",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                4,
                "Finalize",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
        ]);
        w.replay(&t).expect("replay");
        assert_eq!(w.state_of("t0"), Some(TaskState::Idle));
    }

    #[test]
    fn host_call_suspend_resume() {
        let mut w = AsyncWorld::new();
        w.set_root("t0");
        let t = trace(vec![
            step(
                0,
                "CreateTask",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "MakeRunnable",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "BeginRun",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                3,
                "IssueHostCall",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                4,
                "Suspend",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                5,
                "ReceiveHostReturn",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                6,
                "Resume",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                7,
                "Complete",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
        ]);
        w.replay(&t).expect("replay");
    }

    #[test]
    fn cancel_before_complete_blocks_complete() {
        let mut w = AsyncWorld::new();
        w.set_root("t0");
        let t = trace(vec![
            step(
                0,
                "CreateTask",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "MakeRunnable",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "BeginRun",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                3,
                "RequestCancel",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            // Complete rejects because a cancel request is pending.
            step(
                4,
                "Complete",
                &[("t", "t0")],
                Some(ExpectedOutcome::Rejected {
                    trap: "CancelRequestedBeforeComplete".to_string(),
                }),
            ),
            // ObserveCancel moves the task to Cancelled.
            step(
                5,
                "ObserveCancel",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                6,
                "Finalize",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
        ]);
        w.replay(&t).expect("replay");
    }

    #[test]
    fn child_must_terminate_before_parent_finalizes() {
        let mut w = AsyncWorld::new();
        w.set_root("t0");
        let t = trace(vec![
            step(
                0,
                "CreateTask",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                1,
                "MakeRunnable",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                2,
                "BeginRun",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                3,
                "CreateTask",
                &[("t", "t1")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                4,
                "MakeRunnable",
                &[("t", "t1")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                5,
                "BeginRun",
                &[("t", "t1")],
                Some(ExpectedOutcome::Succeeded),
            ),
            // Parent reaches Completed but can't Finalize while child still runs.
            step(
                6,
                "Complete",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                7,
                "Finalize",
                &[("t", "t0")],
                Some(ExpectedOutcome::Rejected {
                    trap: "ChildStillActive".to_string(),
                }),
            ),
            step(
                8,
                "Complete",
                &[("t", "t1")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                9,
                "Finalize",
                &[("t", "t1")],
                Some(ExpectedOutcome::Succeeded),
            ),
            step(
                10,
                "Finalize",
                &[("t", "t0")],
                Some(ExpectedOutcome::Succeeded),
            ),
        ]);
        w.replay(&t).expect("replay");
    }
}
