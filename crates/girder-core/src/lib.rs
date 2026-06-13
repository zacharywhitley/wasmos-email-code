//! Girder core vocabulary.
//!
//! Foundational types shared by every crate (DESIGN.md §16). This is the Rust
//! mirror of `wit/actor.wit`'s `types` interface (see `docs/S0-actor-world.md`),
//! using native Rust representations — notably a real `u128` for
//! [`IncarnationId`] (the WIT hi/lo split exists only because WIT lacks u128).
//!
//! Dependency-free by design: the core vocabulary must not couple to Wasmtime,
//! Tokio, or anything else.

#![forbid(unsafe_code)]

use std::error::Error;
use std::fmt;

// ---------------------------------------------------------------------------
// Identity (DESIGN.md §5.2–5.3)
// ---------------------------------------------------------------------------

/// Per-incarnation identity. A `u128` (§5.2), opaque to guests, **new on every
/// restart**. Generation (random / UUIDv7) is the runtime's job; core only
/// defines the type so it stays dependency-free.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IncarnationId(pub u128);

/// Stable registry key callers address (§5.2). A restarted actor keeps its
/// `ActorName` but is a new [`IncarnationId`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActorName(pub String);

impl ActorName {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
}

impl fmt::Display for ActorName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A reference captured at acquisition time (§5.3). Sending via a ref whose
/// `incarnation` no longer matches the registry's binding fails with
/// [`SendError::StaleReference`] — never silently retargeted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ActorRef {
    pub name: ActorName,
    pub incarnation: IncarnationId,
}

/// Host-assigned request/reply correlation (§5.3). Guests never mint these;
/// correlation is incarnation-scoped (a late reply from a dead incarnation is
/// dropped, not delivered to its successor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CorrelationId(pub u64);

/// Identity of a Shared Immutable Region (§13.3). Opaque host handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SharedRegionId(pub u64);

/// Capability enforcement mode (§9). The guest contract is identical in both
/// modes (S2 MVP form); only host-side enforcement differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityMode {
    /// MVP default & critical path (§9.1): no host capability code; a
    /// guest-initiated `call` reaches any actor. Zero overhead.
    Unmanaged,
    /// Opt-in (§9.1): a guest-initiated `call` is allowed only if the calling
    /// actor was granted `call:<target>` (or `call:*`) in its `SpawnSpec`
    /// (`capability_grants`). Delegation/revocation are deferred (§15.2).
    Managed,
}

// ---------------------------------------------------------------------------
// Messaging (DESIGN.md §6)
// ---------------------------------------------------------------------------

/// Mailbox lane (§6.1). Replies use a reserved lane drained ahead of requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    Request,
    Reply,
}

/// Canonical message (§6.2). `payload` is inline bytes; large payloads travel
/// as buffer/SIR handles (§6.4, §13.3) in a later contract revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub source: ActorRef,
    pub destination: ActorName,
    pub correlation: Option<CorrelationId>,
    pub message_type: String,
    pub payload: Vec<u8>,
    pub metadata: Vec<(String, String)>,
    /// Host-stamped nanoseconds. Guests never read a clock (§11.1).
    pub timestamp_nanos: u64,
    pub lane: Lane,
}

// ---------------------------------------------------------------------------
// Errors (DESIGN.md §6.5, §8.4) — manual impls keep core dependency-free.
// ---------------------------------------------------------------------------

/// Graceful, guest-returned failure. **Distinct from a trap**: a trap is
/// observed host-side as `Err` from `call_async` and classified
/// [`FailureClass::Trap`] (§8.4); this is the guest reporting a handled error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActorError {
    InvalidMessage(String),
    Internal(String),
}

impl fmt::Display for ActorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ActorError::InvalidMessage(m) => write!(f, "invalid message: {m}"),
            ActorError::Internal(m) => write!(f, "internal actor error: {m}"),
        }
    }
}
impl Error for ActorError {}

/// Non-blocking `send` outcome (§6.5). A full request lane returns
/// `MailboxFull` rather than blocking — the cyclic-backpressure deadlock is
/// structurally impossible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    MailboxFull,
    NoSuchActor,
    StaleReference,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SendError::MailboxFull => f.write_str("mailbox full"),
            SendError::NoSuchActor => f.write_str("no such actor"),
            SendError::StaleReference => f.write_str("stale actor reference"),
        }
    }
}
impl Error for SendError {}

/// Request/reply outcome for the `call` primitive (host-async; §10.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    MailboxFull,
    NoSuchActor,
    StaleReference,
    CalleeFailed(String),
    Timeout,
    Cancelled,
    /// §9: the host refused the call (no valid capability / grant).
    Unauthorized,
    /// §9.3: the capability (or an ancestor) was revoked.
    Revoked,
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallError::MailboxFull => f.write_str("callee mailbox full"),
            CallError::NoSuchActor => f.write_str("no such actor"),
            CallError::StaleReference => f.write_str("stale actor reference"),
            CallError::CalleeFailed(m) => write!(f, "callee failed: {m}"),
            CallError::Timeout => f.write_str("call timed out"),
            CallError::Cancelled => f.write_str("call cancelled"),
            CallError::Unauthorized => f.write_str("unauthorized (no capability)"),
            CallError::Revoked => f.write_str("capability revoked"),
        }
    }
}
impl Error for CallError {}

// ---------------------------------------------------------------------------
// Failure taxonomy & lifecycle (DESIGN.md §8.4–8.5, §5.5)
// ---------------------------------------------------------------------------

/// Why an incarnation terminated abnormally (§8.4). Restart policy may branch
/// on the class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureClass {
    /// Wasm trap (`Err` from `call_async`). Unrecoverable; instance discarded.
    Trap(String),
    /// `ResourceLimiter` / fuel / mailbox / spawn / stack budget.
    ResourceExhausted(String),
    /// Epoch deadline (§7.4) — covers hangs and logical deadlocks.
    DeadlineExceeded,
    /// Policy-driven / shutdown / (Managed) revocation cascade.
    SupervisorKilled,
}

impl fmt::Display for FailureClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FailureClass::Trap(m) => write!(f, "trap: {m}"),
            FailureClass::ResourceExhausted(m) => write!(f, "resource exhausted: {m}"),
            FailureClass::DeadlineExceeded => f.write_str("deadline exceeded"),
            FailureClass::SupervisorKilled => f.write_str("supervisor killed"),
        }
    }
}

/// Terminal outcome of an incarnation. A normal `handle`/`run` return is
/// `Completed`, not a failure (§8.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Termination {
    Completed,
    Failed(FailureClass),
}

/// Supervision/monitor signal (§5.3, §8). A monitor on an actor receives
/// `Restarted` when the name rebinds to a new incarnation, and `Down` when the
/// actor terminates for good (restart limit reached or completed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonitorEvent {
    Restarted {
        name: ActorName,
        old: IncarnationId,
        new: IncarnationId,
    },
    Down {
        name: ActorName,
        incarnation: IncarnationId,
        reason: Termination,
    },
}

/// Actor lifecycle states (§5.5). `Restarting` always transits through a fresh
/// `Initializing` with a new [`IncarnationId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleState {
    Created,
    Initializing,
    Ready,
    Running,
    Waiting,
    Failed,
    Restarting,
    Stopping,
    Terminated,
}

// ---------------------------------------------------------------------------
// Spawn spec & budgets (DESIGN.md §8.5, §13.2, §5.4, §13.3)
// ---------------------------------------------------------------------------

/// Component (default, WIT-typed, shared-nothing) vs core-module SIR actor
/// (trusted, custom ABI, shared read-only memory) — the two MVP flavors
/// (§5.4, §10.2, §13.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorFlavor {
    Component,
    CoreModuleSir,
}

/// Turn-based (default; stack released between turns) vs long-running loop
/// (opt-in; stack held for life) (§5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecMode {
    Turn,
    Loop,
    /// T1 (spike S5 / DESIGN v0.9 §11): a turn-actor (same `init`/`handle`
    /// contract) on the `tvm-actor` world — additionally imports the tvm-wasm
    /// memory substrate. Parallel to `Loop` (B1): a new world selected here,
    /// not a SpawnSpec-shape change.
    Tvm,
    /// A turn-actor (same `init`/`handle` contract) that additionally imports
    /// WASI 0.2 — for heavyweight guests compiled with wasi-sdk that need
    /// `wasi:random`/`wasi:clocks`. The host grants a
    /// *sandboxed* WasiCtx (no preopens, no env): the only ambient authority is
    /// randomness, clocks, and stderr logging. Opt-in per spawn — a non-WASI
    /// actor never gets these imports. Parallel to `Tvm`: a new world here, not
    /// a SpawnSpec-shape change.
    TurnWasi,
}

/// Reference to a pre-compiled module/component. Compiled once and shared
/// immutably across instances (§10.4); core only carries the identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ModuleRef {
    /// Filesystem path (Phase 0 / M0 convenience).
    Path(String),
    /// Opaque registry id assigned by `girder-wasmtime`.
    CompiledId(u64),
}

/// Per-actor budgets (§13.2). Breach → [`FailureClass::ResourceExhausted`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Budgets {
    pub max_linear_memory_bytes: u64,
    pub mailbox_capacity: u32,
    pub reply_lane_reserve: u32,
    /// Loop-actor fiber-stack budget (§10.4); ignored for turn-based.
    pub max_resident_loop_stacks: u32,
    pub restart_limit: u32,
    /// Per-turn epoch-slice budget (§7.4/§8.4): a turn yields for fairness up
    /// to this many slices, then traps `DeadlineExceeded`. Generous by
    /// default so normal compute never trips; lower it to test hang handling.
    pub max_turn_slices: u64,
    /// E1 (tvm-wasm `PerActorTvmHost`): per-actor *outstanding* tvm-region
    /// bytes. `0` = unlimited (default; preserves T1's "tvm fault is
    /// graceful" behaviour). Non-zero opts the actor into the
    /// host-side budget — an overrun classifies as
    /// `ResourceExhausted` (fatal-and-restartable, because restart
    /// releases this actor's regions). The substrate stays shared
    /// (one `SharedTvmHost` per `Runtime`); only this actor's
    /// accounting is private.
    pub max_tvm_outstanding_bytes: u64,
}

impl Default for Budgets {
    fn default() -> Self {
        // Conservative placeholders; real values come from §17 benchmarks.
        Self {
            max_linear_memory_bytes: 64 * 1024 * 1024,
            mailbox_capacity: 1024,
            reply_lane_reserve: 64,
            max_resident_loop_stacks: 256,
            restart_limit: 8,
            max_turn_slices: 2000,        // ≈10 s at EPOCH_SLICE≈5 ms
            max_tvm_outstanding_bytes: 0, // unlimited — pre-E1 behaviour
        }
    }
}

/// Everything the supervisor persists to re-instantiate a failed actor as a
/// fresh incarnation (§8.5). Without this, restart is impossible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    pub module: ModuleRef,
    pub name: ActorName,
    pub flavor: ActorFlavor,
    pub exec_mode: ExecMode,
    pub init_args: Vec<u8>,
    pub budgets: Budgets,
    /// Unmanaged mode (MVP critical path, §9.1) carries none; reserved so the
    /// Managed-mode path is additive (§9.3, M4).
    pub capability_grants: Vec<CapabilityGrant>,
    /// Per-actor `CapabilityMode` (E4). `None` (the default) inherits the
    /// runtime's mode (`Runtime::new()` → `Unmanaged`, `Runtime::new_managed()`
    /// → `Managed`); `Some(mode)` overrides it just for this actor. Lets a
    /// Managed runtime carve out a trusted Unmanaged subtree (or vice versa)
    /// without partitioning the runtime — e.g. an operator-trusted control
    /// plane running Unmanaged inside an otherwise-Managed deployment.
    pub capability_mode: Option<CapabilityMode>,
}

/// Placeholder for a Managed-mode grant (§9). Unmanaged ignores grants
/// entirely; this exists so [`SpawnSpec`] is forward-compatible without churn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityGrant {
    pub kind: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_reference_is_inequality_of_incarnation_not_name() {
        let name = ActorName::new("worker-1");
        let live = ActorRef {
            name: name.clone(),
            incarnation: IncarnationId(1),
        };
        let stale = ActorRef {
            name: name.clone(),
            incarnation: IncarnationId(2),
        };
        // Same name, different incarnation → not equal → host rejects as stale.
        assert_ne!(live, stale);
        assert_eq!(live.name, stale.name);
    }

    #[test]
    fn error_types_are_std_errors() {
        fn assert_err<E: std::error::Error>(_: &E) {}
        assert_err(&ActorError::Internal("x".into()));
        assert_err(&SendError::MailboxFull);
        assert_err(&CallError::Timeout);
    }

    #[test]
    fn defaults_are_sane() {
        let b = Budgets::default();
        assert!(b.reply_lane_reserve < b.mailbox_capacity);
    }
}
