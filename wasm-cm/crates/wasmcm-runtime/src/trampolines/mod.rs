//! `Runtime<E>` trampoline synthesis cluster — the 33 fns that mint
//! canon-lower trampolines for every runtime built-in the wasm-cm
//! spec exposes (resource-canon, error-context, future, waitable-set,
//! stream, task, subtask, context, backpressure).
//!
//! Extracted from `runtime_impl.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4
//! (second-pass sibling extraction, followup 5/5).
//!
//! A followup sibling-split (this module) further sliced the cluster
//! into per-topic files:
//!
//! - [`resource`] — `canon resource.new/drop/rep`
//! - [`error_context`] — M12a `canon error-context.*`
//! - [`futures`] — M12b `canon future.*` tier A
//! - [`waitable_set`] — M12e-alpha `canon waitable-set.*` + join
//! - [`task_subtask`] — M12e-alpha `canon task/subtask.cancel/drop`
//! - [`streams`] — M12d `canon stream.*` tier A/B
//! - [`async_task`] — M12c `canon task.return`, `context.*`,
//!   `backpressure.*`
//!
//! Every trampoline synthesiser remains a `pub(crate)` method on
//! `Runtime<E>`; each sibling module contributes an `impl<E:
//! HostEngine> Runtime<E>` block. No visibility change relative to
//! pre-split.

mod async_task;
mod error_context;
mod futures;
mod resource;
mod streams;
mod task_subtask;
mod waitable_set;
