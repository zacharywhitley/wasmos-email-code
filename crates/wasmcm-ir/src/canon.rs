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

    /// Any Preview-3 opcode we recognize structurally but do not
    /// execute in v0.1.
    Deferred(DeferredCanon),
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
