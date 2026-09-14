//! Canonical operations (section id 8 — `docs/milestones/m1-artifacts/research-cm-binary.md`).
//!
//! Only the five v0.1 concrete forms are executable; every other opcode
//! (async, streams, futures, error-context, waitables, threads) is
//! preserved verbatim in a [`DeferredCanon`] alongside its
//! [`crate::deferred::Feature`] tag so the ledger on
//! [`crate::Component::features_used`] is complete and the wire round-
//! trips.

use alloc::boxed::Box;

use crate::deferred::Feature;
use crate::index::{CoreFuncIdx, CoreMemIdx, FuncIdx, TypeIdx};
use crate::types::ValType;

/// The string encoding option for `canon lift` / `canon lower`.
///
/// A bind-time constant per lifted / lowered function; not a per-call
/// runtime decision (Explainer.md → *Canonical Definitions*).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum StringEncoding {
    /// `utf8` (default).
    #[default]
    Utf8,
    /// `utf16`.
    Utf16,
    /// `latin1+utf16`.
    Latin1Utf16,
}

/// The `opts` bag on `canon lift` / `canon lower` and friends.
///
/// Preview-3 fields (`async_`, `callback`, `always_task_return`) are
/// present in the shape so promoting them is a defaults change, not a
/// consumer-visible enum reshape (critique #4).
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct CanonOpts {
    /// `(memory M)` — core memory used for lift/lower.
    pub memory: Option<CoreMemIdx>,
    /// `(realloc R)` — realloc function used to allocate outbound
    /// buffers.
    pub realloc: Option<CoreFuncIdx>,
    /// `(post-return P)` — post-return cleanup func, `lift`-only.
    pub post_return: Option<CoreFuncIdx>,
    /// String encoding for `string` / `list<char>` lift/lower.
    pub string_encoding: StringEncoding,
    /// Async lift / lower (🔀). Default `false`; deferred.
    pub async_: bool,
    /// Async callback func (🔀). Default `None`; deferred.
    pub callback: Option<CoreFuncIdx>,
    /// `always-task-return` opt (🔀). Default `false`; deferred.
    pub always_task_return: bool,
}

/// A canonical operation entry.
///
/// Concrete `Lift` / `Lower` / `Resource*` are executable. `Deferred`
/// preserves the payload of every other opcode from
/// `research-cm-binary.md` §Canon Section verbatim so the round-trip
/// stays byte-exact and promoting a feature is just a match-arm swap.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum Canon {
    /// `canon lift core_func opts type` — bind a core func into a
    /// component func.
    Lift {
        /// The lifted core function.
        core_func: CoreFuncIdx,
        /// Bind-time options.
        opts: CanonOpts,
        /// Result component func type (`typeidx` → `TypeDef::Func`).
        ty: TypeIdx,
    },
    /// `canon lower func opts` — bind a component func into a core
    /// func.
    Lower {
        /// The lowered component function.
        func: FuncIdx,
        /// Bind-time options.
        opts: CanonOpts,
    },
    /// `canon resource.new T` — bind an allocator for owned handles of
    /// resource type `T`.
    ResourceNew(TypeIdx),
    /// `canon resource.drop T` — bind the drop core-func for handles
    /// of resource type `T`.
    ResourceDrop(TypeIdx),
    /// `canon resource.rep T` — bind the rep-extractor for handles of
    /// resource type `T`.
    ResourceRep(TypeIdx),

    // --- M12a Error-Context ---
    //
    // Three concrete arms for the error-context canon family (📝):
    // `error-context.new` mints a fresh handle from a UTF-8 debug
    // string read out of guest memory; `error-context.debug-message`
    // returns the associated string back into guest memory via
    // `cabi_realloc`; `error-context.drop` releases the slot. All
    // three are backed by a per-`RuntimeInstance` string handle table
    // (see `wasmcm_runtime::ErrorContextTable`) with slot recycling.
    //
    // Only `error-context.new` and `error-context.debug-message` carry
    // canonical options (memory + realloc + string encoding); `drop`
    // takes only the handle.  See
    // `docs/holdout-1-async-cm-scoping.md` §M12a for the sub-milestone
    // scope.
    /// `canon error-context.new $opts` — allocate a fresh
    /// error-context handle from a debug string held at
    /// `[msg_ptr: i32, msg_len: i32]`.  Returns `[handle: i32]`.
    ErrorContextNew {
        /// Bind-time canonical options (memory, string encoding) for
        /// the debug-message read.  `realloc` and `post-return` are
        /// unused for a read-only lift and are ignored if supplied.
        opts: CanonOpts,
    },
    /// `canon error-context.debug-message $opts` — read the debug
    /// string associated with an error-context handle.  Guest passes
    /// `[handle: i32, out_ptr: i32]`; the trampoline writes an 8-byte
    /// `(ptr, len)` list-descriptor into guest memory at `out_ptr`
    /// after copying the payload through `realloc`.
    ErrorContextDebugMessage {
        /// Bind-time canonical options.  Both `memory` and `realloc`
        /// are required for the debug-message lower.
        opts: CanonOpts,
    },
    /// `canon error-context.drop` — release the slot at
    /// `[handle: i32]`.  No options; no result.
    ErrorContextDrop,

    // --- M12b Futures tier A (resolve-then-read invariant) ---
    //
    // These seven arms carry the type-index payload the async-CM
    // milestone needs to shape a per-op trampoline. `future.read` /
    // `future.write` also carry the [`CanonOpts`] bag from the wire so
    // the runtime can lift/lower the payload against the caller-
    // supplied memory + realloc (Tier A only accepts default opts —
    // richer opts surface at trampoline-invoke time as
    // `Unsupported`). See `docs/holdout-1-async-cm-scoping.md` §M12b.
    /// `canon future.new $t` — allocate a pending future of payload
    /// type `$t`; result is `[i64]` packing `write_handle << 32 |
    /// read_handle`.
    FutureNew(TypeIdx),
    /// `canon future.read $t $opts` — guest-side read from a readable
    /// future handle. Tier A: only resolved (Ready) futures may be
    /// observed; pending futures trap.
    FutureRead {
        /// The `future<T>` type index the caller expects.
        ty: TypeIdx,
        /// Bind-time canonical options (memory / realloc / string
        /// encoding) for the payload copy.
        opts: CanonOpts,
    },
    /// `canon future.write $t $opts` — guest-side write to a writable
    /// future handle. Tier A: single-shot; a second write traps.
    FutureWrite {
        /// The `future<T>` type index the caller expects.
        ty: TypeIdx,
        /// Bind-time canonical options for the payload copy.
        opts: CanonOpts,
    },
    /// `canon future.cancel-read $t` — cancel an outstanding read.
    /// Tier A: no scheduler, so cancel is a state-only no-op that
    /// returns DONE synchronously.
    FutureCancelRead {
        /// The `future<T>` type index.
        ty: TypeIdx,
        /// If `false`, block until cancellation completes rather than
        /// return `BLOCKED`. Tier A: parameter accepted but ignored.
        async_: bool,
    },
    /// `canon future.cancel-write $t` — cancel an outstanding write.
    /// Same Tier A semantics as [`Self::FutureCancelRead`].
    FutureCancelWrite {
        /// The `future<T>` type index.
        ty: TypeIdx,
        /// If `false`, block until cancellation completes rather than
        /// return `BLOCKED`.
        async_: bool,
    },
    /// `canon future.drop-readable $t` — release the readable end.
    FutureDropReadable(TypeIdx),
    /// `canon future.drop-writable $t` — release the writable end.
    FutureDropWritable(TypeIdx),

    // --- M12e-alpha Waitables (state-only primitives) ---
    //
    // Five executable arms for the waitable-set canon family.
    // `waitable-set.wait` traps at trampoline invoke with a documented
    // "requires the M12e-beta scheduler" diagnostic; the others are
    // fully wired against the per-instance `WaitableSetTable`. See
    // `docs/m12e-scheduler-design.md` for the alpha/beta split.
    //
    // Every arm surfaces a core-func in the guest module's import
    // space, so the parser pushes each onto `builder.core_funcs`
    // (same shape as the M12b futures arms).
    /// `canon waitable-set.new` — `[] -> [i32]`. Allocate a new
    /// waitable set; returns its handle.
    WaitableSetNew,
    /// `canon waitable-set.wait $mem` — `[set:i32, addr:i32] -> [i32]`.
    /// Suspend the calling task until any joined waitable is Ready.
    /// **M12e-alpha:** traps with a documented M12e-beta pointer.
    WaitableSetWait {
        /// If `true`, this callsite may be reentered while waiting.
        cancellable: bool,
        /// Which core memory the event payload word is written to.
        memory: CoreMemIdx,
    },
    /// `canon waitable-set.poll $mem` — `[set:i32, addr:i32] -> [i32]`.
    /// Non-blocking check for a Ready waitable. Alpha: always returns
    /// NONE (0) — no wakers wired yet.
    WaitableSetPoll {
        /// If `true`, this callsite may be reentered while polling.
        cancellable: bool,
        /// Which core memory the event payload word would be written
        /// to on a hit.
        memory: CoreMemIdx,
    },
    /// `canon waitable-set.drop` — `[i32] -> []`. Release the set.
    /// Alpha: traps if the set is non-empty.
    WaitableSetDrop,
    /// `canon waitable.join` — `[waitable:i32, set:i32] -> []`. Push
    /// a waitable (future / stream / subtask handle) into the set.
    /// Alpha: state-only push; no wake-side subscription is wired.
    WaitableJoin,

    // --- M12e-alpha adjacent async-task canons (diagnostic-only) ---
    //
    // These four opcodes are meaningless without a scheduler (yield /
    // cancel presuppose one), so alpha wires them as trampolines that
    // trap with a specific M12e-beta pointer. Lifting them out of
    // `Canon::Deferred` turns a generic "deferred canon" diagnostic
    // into "you reached the M12e async family; beta is not landed"
    // that names the specific op.
    //
    // `TaskReturn { result, opts }` belongs to M12c (async-task
    // minimal) — we leave it in `Canon::Deferred` for the M12c
    // agent's pass.
    /// `canon task.cancel` — `[] -> []`. Alpha: trap with M12e-beta
    /// pointer.
    TaskCancel,
    /// `canon subtask.cancel` — `[i32] -> [i32]`. Alpha: trap with
    /// M12e-beta pointer.
    SubtaskCancel {
        /// If `false`, block until cancellation completes rather than
        /// return `BLOCKED`.
        async_: bool,
    },
    /// `canon subtask.drop` — `[i32] -> []`. Alpha: trap with
    /// M12e-beta pointer.
    SubtaskDrop,

    // --- M12d Streams tier A (bounded buffered producer-then-consumer) ---
    //
    // The seven stream canons carry the type-index payload the runtime
    // needs to shape a per-op trampoline. `stream.read` / `stream.write`
    // also carry the [`CanonOpts`] bag from the wire so the runtime can
    // lift/lower the payload against the caller-supplied memory +
    // realloc. Tier A treats streams as host-driven ring buffers: the
    // producer pushes items, drops the writable end, and the consumer
    // drains. Interleaved reader/writer (real async) requires the
    // M12e scheduler. See `docs/holdout-1-async-cm-scoping.md` §M12d.
    /// `canon stream.new $t` — allocate a pending stream of payload
    /// type `$t`; result is `[i64]` packing `write_handle << 32 |
    /// read_handle`.
    StreamNew(TypeIdx),
    /// `canon stream.read $t $opts` — guest-side pull from a readable
    /// stream handle. Tier A: the count/status word is returned; the
    /// guest-memory copy of drained items still traps at invocation
    /// time (payload lift requires engine + memory access unavailable
    /// in the callback surface).
    StreamRead {
        /// The `stream<T>` type index the caller expects.
        ty: TypeIdx,
        /// Bind-time canonical options (memory / realloc / string
        /// encoding) for the payload copy.
        opts: CanonOpts,
    },
    /// `canon stream.write $t $opts` — guest-side push to a writable
    /// stream handle. Tier A: same invocation-time constraints as
    /// [`Self::StreamRead`] on the payload copy.
    StreamWrite {
        /// The `stream<T>` type index the caller expects.
        ty: TypeIdx,
        /// Bind-time canonical options for the payload copy.
        opts: CanonOpts,
    },
    /// `canon stream.cancel-read $t` — cancel an outstanding read.
    /// Tier A: no scheduler, so cancel is a state-only no-op that
    /// returns DONE synchronously.
    StreamCancelRead {
        /// The `stream<T>` type index.
        ty: TypeIdx,
        /// If `false`, block until cancellation completes rather than
        /// return `BLOCKED`. Tier A: parameter accepted but ignored.
        async_: bool,
    },
    /// `canon stream.cancel-write $t` — cancel an outstanding write.
    /// Same Tier A semantics as [`Self::StreamCancelRead`].
    StreamCancelWrite {
        /// The `stream<T>` type index.
        ty: TypeIdx,
        /// If `false`, block until cancellation completes rather than
        /// return `BLOCKED`.
        async_: bool,
    },
    /// `canon stream.drop-readable $t` — release the readable end.
    /// When both ends have dropped, the slot itself is retired.
    StreamDropReadable(TypeIdx),
    /// `canon stream.drop-writable $t` — release the writable end.
    /// When the writer drops with items still buffered, subsequent
    /// reads drain the buffer then observe the CLOSED status.
    StreamDropWritable(TypeIdx),

    // --- M12c Async-task minimal ---
    //
    // Five concrete arms for the async-task family (🔀) — task.return,
    // context.{get,set}, backpressure.{inc,dec}.  All five are backed
    // by a per-`RuntimeInstance` `TaskState` (see
    // `wasmcm_runtime::TaskState`); no scheduler / no fibers / no
    // waitables.  Unlocks `opts.async_ = true` + `opts.always_task_return
    // = true` for the same-task-synchronous lift shape wit-bindgen 0.36+
    // emits for `async func () -> T` where the body is host-side sync.
    //
    // Sibling opcodes (`task.cancel`, `subtask.{cancel,drop}`,
    // `backpressure.set` legacy) stay in `Canon::Deferred` — subtask
    // machinery gates on Waitables (M12e); the legacy backpressure.set
    // was removed from the spec (🔀✕).
    //
    // See `docs/holdout-1-async-cm-scoping.md` §M12c for the sub-
    // milestone scope + boundaries.
    /// `canon task.return $result $opts` — return a value from an
    /// async task.  The value is captured into the per-instance
    /// [`crate::Component`]-scoped `TaskState.return_value`; the outer
    /// `call_export` host-side caller pulls it via
    /// `RuntimeInstance::take_task_return`.
    TaskReturn {
        /// The result type, if any.  `None` means the task returns
        /// unit; the flat-arg count is 0.
        result: Option<ValType>,
        /// Bind-time canonical options.  Tier A memory-free lift only
        /// — `memory`/`realloc` are accepted at bind time but
        /// aggregate results transiting guest memory refuse at
        /// trampoline-synthesis time (parallel Holdout 3 boundary).
        opts: CanonOpts,
    },
    /// `canon context.get $ty $slot` — read a task-local context slot.
    /// The wire's `ty` is always core `i32` or `i64`; the runtime
    /// widens both to a `u64` slot and truncates on read.
    ContextGet {
        /// The slot's core-wasm value type.  Wire-limited to I32/I64;
        /// other cores surface as `Unsupported` at synthesis time.
        ty: ContextValType,
        /// Slot index within the per-task context storage.
        slot: u32,
    },
    /// `canon context.set $ty $slot` — write a task-local context slot.
    ContextSet {
        /// The slot's core-wasm value type.
        ty: ContextValType,
        /// Slot index.
        slot: u32,
    },
    /// `canon backpressure.inc` — increment the per-instance
    /// backpressure counter.  Single-task M12c: the counter is
    /// observed via host getter but no scheduler consults it.
    BackpressureInc,
    /// `canon backpressure.dec` — decrement the per-instance
    /// backpressure counter.
    BackpressureDec,

    /// Any Preview-3 opcode we recognize structurally but do not
    /// execute in v0.1.
    Deferred(DeferredCanon),
}

/// Core-wasm value type for a `context.get` / `context.set` canon
/// operation.  The wire only permits `i32` (with `i64` gated on the
/// component-model 64-bit feature); every other core value type is
/// refused at parse / synthesis time.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ContextValType {
    /// `i32`.
    I32,
    /// `i64`.
    I64,
}

/// A deferred canonical operation, preserved verbatim.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DeferredCanon {
    /// Which opcode this was.
    pub kind: DeferredCanonKind,
    /// Which feature the opcode belongs to; mirrored into
    /// [`crate::FeatureSet`] at the enclosing component.
    pub feature: Feature,
    /// Raw immediate-bytes payload as it appeared on the wire, so a
    /// downstream tool can round-trip without loss.
    pub raw: Box<[u8]>,
}

/// Enumeration of every Preview-3 canon opcode WasmCM knows about but
/// does not execute in v0.1. Tags mirror the discriminants tabulated
/// in `research-cm-binary.md` §Canon Section.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub enum DeferredCanonKind {
    // --- Async task / backpressure / context / subtask (🔀) ---
    /// `backpressure.set` (removed).
    BackpressureSet,
    /// `backpressure.inc`.
    BackpressureInc,
    /// `backpressure.dec`.
    BackpressureDec,
    /// `task.return`.
    TaskReturn,
    /// `task.cancel`.
    TaskCancel,
    /// `context.get`.
    ContextGet,
    /// `context.set`.
    ContextSet,
    /// `subtask.cancel`.
    SubtaskCancel,
    /// `subtask.drop`.
    SubtaskDrop,

    // --- Streams (🔀) ---
    /// `stream.new`.
    StreamNew,
    /// `stream.read`.
    StreamRead,
    /// `stream.write`.
    StreamWrite,
    /// `stream.cancel-read`.
    StreamCancelRead,
    /// `stream.cancel-write`.
    StreamCancelWrite,
    /// `stream.drop-readable`.
    StreamDropReadable,
    /// `stream.drop-writable`.
    StreamDropWritable,

    // --- Futures (🔀) ---
    /// `future.new`.
    FutureNew,
    /// `future.read`.
    FutureRead,
    /// `future.write`.
    FutureWrite,
    /// `future.cancel-read`.
    FutureCancelRead,
    /// `future.cancel-write`.
    FutureCancelWrite,
    /// `future.drop-readable`.
    FutureDropReadable,
    /// `future.drop-writable`.
    FutureDropWritable,

    // --- Error-context (📝) ---
    /// `error-context.new`.
    ErrorContextNew,
    /// `error-context.debug-message`.
    ErrorContextDebugMessage,
    /// `error-context.drop`.
    ErrorContextDrop,

    // --- Waitables (🔀) ---
    /// `waitable-set.new`.
    WaitableSetNew,
    /// `waitable-set.wait`.
    WaitableSetWait,
    /// `waitable-set.poll`.
    WaitableSetPoll,
    /// `waitable-set.drop`.
    WaitableSetDrop,
    /// `waitable.join`.
    WaitableJoin,

    // --- Threads (🧵) ---
    /// `thread.index`.
    ThreadIndex,
    /// `thread.new-indirect`.
    ThreadNewIndirect,
    /// `thread.resume-later`.
    ThreadResumeLater,
    /// `thread.suspend`.
    ThreadSuspend,
    /// `thread.yield`.
    ThreadYield,
    /// `thread.suspend-then-resume`.
    ThreadSuspendThenResume,
    /// `thread.suspend-then-promote`.
    ThreadSuspendThenPromote,
    /// `thread.yield-then-resume`.
    ThreadYieldThenResume,
    /// `thread.yield-then-promote`.
    ThreadYieldThenPromote,

    // --- Shared-everything threads (🧵②) ---
    /// `thread.spawn-ref`.
    ThreadSpawnRef,
    /// `thread.spawn-indirect`.
    ThreadSpawnIndirect,
    /// `thread.available-parallelism`.
    ThreadAvailableParallelism,
}
