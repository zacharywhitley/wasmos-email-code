//! ADR-0029 Phase 6.5.e Session 2 (2026-09-02) — wasmos-native
//! install path for the `girder:actor/host@0.1.0` interface every
//! actor imports (turn / loop / tvm flavors).
//!
//! Sibling of [`crate::control_ctl_wasmos`] (Session 1). Retires
//! the HOST side of the three `bind` / `bind_loop` / `bind_tvm`
//! bindgen! blocks' `Host` trait — the single
//! `bind::girder::actor::host::add_to_linker` call site in
//! [`crate::GirderEngine::linker_opts`] cuts over to
//! [`install_actor_host_imports`], which drives all three actor
//! flavors atomically (they all reuse the same `bind::girder::actor::
//! host` via bindgen `with:`).
//!
//! # Scope discipline
//!
//! - Retires the HOST-side ctl dispatch (`add_to_linker`).
//! - Guest-side (`turn::init` / `handle` / `loop-lifecycle::run` /
//!   `tvm-actor` variants) still on `wasmtime::component::bindgen!`
//!   — the actor instance types (`TurnActorInstance`,
//!   `TvmTurnActorInstance`, `LoopActorInstance`) still use
//!   `bind::TurnActor::instantiate_async` etc. Their migration is
//!   Session 4.
//!
//! Matches the sqlink Phase 6.2.n Arc 1 + girder Session 1 pattern:
//! shed the wit-bindgen host-trait dispatch first, prove parity,
//! then retire the guest-side bindgen once the export bridge lands.
//!
//! # State access pattern
//!
//! Every method the guest calls needs `&mut HostState` — routing
//! decisions, pending-reply map, liveness counter reset, etc. The
//! [`ActorHostWasmos`] wrapper is STATELESS; each handler pulls
//! `&mut HostState` from `ctx.consumer_state::<HostState>()` at
//! call time. The wasmos v48 async bridge (Session 15b) populates
//! `consumer_state` with `store.data_mut()` per call, which is
//! exactly the sqlink `install_tvm_memory_imports` +
//! `raw_linker_wasmos` per-actor extractor pattern.
//!
//! # Mirror types
//!
//! `bind::girder::actor::types` (bindgen-generated) types don't
//! implement `WitBridge` (they come from a foreign macro), so we
//! define local mirror types with the WitBridge-family derives +
//! `From` converters. Send/Call/Cap-error variants, LogLevel /
//! Lane enums, IncarnationId / ActorRef / ActorError / Message
//! records — the full type surface the interface uses.

use std::sync::Arc;

use wasmos_runtime_api::{
    host_iface, HostCall, HostCallContext, RuntimeError, RuntimeResult, WitEnum, WitRecord,
    WitVariant,
};
use wasmtime::component::{Component, Linker};

use crate::HostState;

// ── Mirror types (WitBridge-derived local siblings of the
// bindgen-generated `bind::girder::actor::types` shapes) ────────

/// Mirror of `wit::IncarnationId` — WIT record `{ hi: u64, lo: u64 }`.
#[derive(Debug, Clone, WitRecord, PartialEq)]
pub struct IncarnationId {
    pub hi: u64,
    pub lo: u64,
}

/// Mirror of `wit::ActorRef` — WIT record `{ name: actor-name,
/// incarnation: incarnation-id }`.
#[derive(Debug, Clone, WitRecord, PartialEq)]
pub struct ActorRef {
    pub name: String,
    pub incarnation: IncarnationId,
}

/// Mirror of `wit::Lane` — WIT enum `{ request, reply }`.
#[derive(Debug, Clone, Copy, WitEnum, PartialEq)]
pub enum Lane {
    Request,
    Reply,
}

/// Mirror of `wit::LogLevel` — WIT enum `{ trace, debug, info, warn, error }`.
#[derive(Debug, Clone, Copy, WitEnum, PartialEq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// Mirror of `wit::SendError` — WIT variant.
#[derive(Debug, Clone, WitVariant, PartialEq)]
pub enum SendError {
    MailboxFull,
    NoSuchActor,
    StaleReference,
}

/// Mirror of `wit::CallError` — WIT variant with two carrying arms
/// (`CalleeFailed(String)`).
#[derive(Debug, Clone, WitVariant, PartialEq)]
pub enum CallError {
    MailboxFull,
    NoSuchActor,
    StaleReference,
    CalleeFailed(String),
    Timeout,
    Cancelled,
    Unauthorized,
    Revoked,
}

/// Mirror of `wit::CapError` — WIT variant.
#[derive(Debug, Clone, WitVariant, PartialEq)]
pub enum CapError {
    Revoked,
    Unauthorized,
    NoSuchCapability,
}

/// Mirror of `wit::Message` — WIT record with 8 fields.
///
/// `metadata` is `list<tuple<string, string>>` → `Vec<(String,
/// String)>` (wasmos supports tuple<A,B> WitBridge blankets +
/// Vec<T> for T: WitBridge).
#[derive(Debug, Clone, WitRecord, PartialEq)]
pub struct Message {
    pub source: ActorRef,
    pub destination: String,
    pub correlation: Option<u64>,
    pub message_type: String,
    pub payload: Vec<u8>,
    pub metadata: Vec<(String, String)>,
    pub timestamp: u64,
    pub lane: Lane,
}

// ── Bidirectional From converters ────────────────────────────────
//
// Bridge the bindgen-generated types (`bind::girder::actor::types`)
// to our WitBridge-derived mirrors. Handler-body facing: the
// original impl worked directly with `wit::*` types, so we pin
// down conversions so those bodies keep reading naturally.

use crate::bind::girder::actor::types as wit;

impl From<wit::IncarnationId> for IncarnationId {
    fn from(v: wit::IncarnationId) -> Self {
        Self { hi: v.hi, lo: v.lo }
    }
}
impl From<IncarnationId> for wit::IncarnationId {
    fn from(v: IncarnationId) -> Self {
        Self { hi: v.hi, lo: v.lo }
    }
}

impl From<wit::ActorRef> for ActorRef {
    fn from(v: wit::ActorRef) -> Self {
        Self {
            name: v.name,
            incarnation: v.incarnation.into(),
        }
    }
}
impl From<ActorRef> for wit::ActorRef {
    fn from(v: ActorRef) -> Self {
        Self {
            name: v.name,
            incarnation: v.incarnation.into(),
        }
    }
}

impl From<wit::Lane> for Lane {
    fn from(v: wit::Lane) -> Self {
        match v {
            wit::Lane::Request => Self::Request,
            wit::Lane::Reply => Self::Reply,
        }
    }
}
impl From<Lane> for wit::Lane {
    fn from(v: Lane) -> Self {
        match v {
            Lane::Request => Self::Request,
            Lane::Reply => Self::Reply,
        }
    }
}

impl From<LogLevel> for wit::LogLevel {
    fn from(v: LogLevel) -> Self {
        match v {
            LogLevel::Trace => Self::Trace,
            LogLevel::Debug => Self::Debug,
            LogLevel::Info => Self::Info,
            LogLevel::Warn => Self::Warn,
            LogLevel::Error => Self::Error,
        }
    }
}

impl From<wit::SendError> for SendError {
    fn from(v: wit::SendError) -> Self {
        match v {
            wit::SendError::MailboxFull => Self::MailboxFull,
            wit::SendError::NoSuchActor => Self::NoSuchActor,
            wit::SendError::StaleReference => Self::StaleReference,
        }
    }
}
impl From<SendError> for wit::SendError {
    fn from(v: SendError) -> Self {
        match v {
            SendError::MailboxFull => Self::MailboxFull,
            SendError::NoSuchActor => Self::NoSuchActor,
            SendError::StaleReference => Self::StaleReference,
        }
    }
}

impl From<wit::CallError> for CallError {
    fn from(v: wit::CallError) -> Self {
        match v {
            wit::CallError::MailboxFull => Self::MailboxFull,
            wit::CallError::NoSuchActor => Self::NoSuchActor,
            wit::CallError::StaleReference => Self::StaleReference,
            wit::CallError::CalleeFailed(s) => Self::CalleeFailed(s),
            wit::CallError::Timeout => Self::Timeout,
            wit::CallError::Cancelled => Self::Cancelled,
            wit::CallError::Unauthorized => Self::Unauthorized,
            wit::CallError::Revoked => Self::Revoked,
        }
    }
}
impl From<CallError> for wit::CallError {
    fn from(v: CallError) -> Self {
        match v {
            CallError::MailboxFull => Self::MailboxFull,
            CallError::NoSuchActor => Self::NoSuchActor,
            CallError::StaleReference => Self::StaleReference,
            CallError::CalleeFailed(s) => Self::CalleeFailed(s),
            CallError::Timeout => Self::Timeout,
            CallError::Cancelled => Self::Cancelled,
            CallError::Unauthorized => Self::Unauthorized,
            CallError::Revoked => Self::Revoked,
        }
    }
}

impl From<wit::CapError> for CapError {
    fn from(v: wit::CapError) -> Self {
        match v {
            wit::CapError::Revoked => Self::Revoked,
            wit::CapError::Unauthorized => Self::Unauthorized,
            wit::CapError::NoSuchCapability => Self::NoSuchCapability,
        }
    }
}
impl From<CapError> for wit::CapError {
    fn from(v: CapError) -> Self {
        match v {
            CapError::Revoked => Self::Revoked,
            CapError::Unauthorized => Self::Unauthorized,
            CapError::NoSuchCapability => Self::NoSuchCapability,
        }
    }
}

impl From<wit::Message> for Message {
    fn from(v: wit::Message) -> Self {
        Self {
            source: v.source.into(),
            destination: v.destination,
            correlation: v.correlation,
            message_type: v.message_type,
            payload: v.payload,
            metadata: v.metadata,
            timestamp: v.timestamp,
            lane: v.lane.into(),
        }
    }
}

// ── The wasmos-native actor host wrapper ─────────────────────────
//
// Stateless — the wasmos v48 async bridge (Session 15b) populates
// `ctx.consumer_state::<HostState>()` with `store.data_mut()` on
// every call, so the handler methods pull `&mut HostState` there.
// Matches the raw_linker_wasmos per-actor extractor pattern.

/// Wasmos-native handler for `girder:actor/host@0.1.0`. All 10
/// methods route through `ctx.consumer_state::<HostState>()` for
/// `&mut HostState` access; no state on the wrapper itself.
///
/// Construction is trivial ([`ActorHostWasmos::new`]); the
/// interesting shape is in the `#[host_iface]` block below.
pub struct ActorHostWasmos;

impl ActorHostWasmos {
    /// Construct — the handler is stateless.
    pub const fn new() -> Self {
        Self
    }
}

impl Default for ActorHostWasmos {
    fn default() -> Self {
        Self::new()
    }
}

/// Pull `&mut HostState` from the ctx's consumer_state slot.
/// Returns a diagnostic RuntimeError if the store data isn't
/// `HostState` — matches the raw_linker_wasmos::AsMutExtractor
/// diagnostic style.
fn extract_host_state<'a>(
    ctx: &'a mut HostCallContext<'_>,
) -> RuntimeResult<&'a mut HostState> {
    ctx.consumer_state::<HostState>().ok_or_else(|| {
        RuntimeError::msg(
            "ActorHostWasmos: no HostState in ctx.consumer_state. Install this composite \
             via `wasmos-runtime-wasmtime-v48::async_bridge::install_stateless_host_call` \
             on a `wasmtime::component::Linker<HostState>` so the bridge populates the \
             consumer-state slot with the expected type.",
        )
    })
}

#[host_iface]
impl ActorHostWasmos {
    /// `send: func(to: actor-name, message-type: string, payload:
    /// list<u8>) -> result<_, send-error>` — M0 stub: always returns
    /// NoSuchActor. Matches the existing behaviour verbatim; the
    /// real send path lands with the M1+ router work.
    async fn send(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _to: String,
        _message_type: String,
        _payload: Vec<u8>,
    ) -> RuntimeResult<Result<(), SendError>> {
        Ok(Err(SendError::NoSuchActor))
    }

    /// `call: func(to: actor-name, message-type: string, payload:
    /// list<u8>) -> result<list<u8>, call-error>` — routes through
    /// the router captured on HostState.routing. Unmanaged mode
    /// skips capability check; Managed mode enforces
    /// `call:<to>` / `call:*` grant.
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        to: String,
        message_type: String,
        payload: Vec<u8>,
    ) -> RuntimeResult<Result<Vec<u8>, CallError>> {
        // Extract router + capability check synchronously, then drop
        // the &mut HostState borrow before awaiting — the router
        // await point must not hold the store borrow (would break
        // Send-ness of the future under a non-Sync HostState).
        let router = {
            let state = extract_host_state(ctx)?;
            if state.routing.mode == Some(girder_core::CapabilityMode::Managed) {
                let want = format!("call:{to}");
                let ok = state
                    .routing
                    .grants
                    .iter()
                    .any(|g| g == &want || g == "call:*");
                if !ok {
                    return Ok(Err(CallError::Unauthorized));
                }
            }
            state.routing.router.clone()
        };
        Ok(route_via(router, to, message_type, payload)
            .await
            .map_err(CallError::from)
            .map(|bytes| bytes))
    }

    /// `call-cap: func(cap: capability, to: actor-name,
    /// message-type: string, payload: list<u8>) -> result<list<u8>,
    /// call-error>` — Managed model with cap-table verify.
    async fn call_cap(
        &self,
        ctx: &mut HostCallContext<'_>,
        cap: u64,
        to: String,
        message_type: String,
        payload: Vec<u8>,
    ) -> RuntimeResult<Result<Vec<u8>, CallError>> {
        let (table, caller, router) = {
            let state = extract_host_state(ctx)?;
            let Some(table) = state.routing.cap_table.clone() else {
                return Ok(Err(CallError::CalleeFailed(
                    "girder: call-cap requires Managed mode".into(),
                )));
            };
            let caller = caller_incarnation(&state.self_ref);
            let router = state.routing.router.clone();
            (table, caller, router)
        };
        // Scope the lock — never held across the await.
        let verdict = table.lock().unwrap().check(cap, caller, &to);
        match verdict {
            Ok(()) => {}
            Err(crate::CapCheck::Revoked) => return Ok(Err(CallError::Revoked)),
            Err(crate::CapCheck::Unauthorized) => {
                return Ok(Err(CallError::Unauthorized));
            }
            Err(crate::CapCheck::NoSuch) => {
                return Ok(Err(CallError::Unauthorized));
            }
        }
        Ok(route_via(router, to, message_type, payload)
            .await
            .map_err(CallError::from))
    }

    /// `my-caps: func() -> list<capability>` — returns the caller's
    /// grants list.
    async fn my_caps(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<u64>> {
        let state = extract_host_state(ctx)?;
        Ok(state.routing.my_caps.clone())
    }

    /// `delegate: func(parent: capability, to: actor-name)
    /// -> result<capability, cap-error>` — mint a scoped child cap.
    async fn delegate(
        &self,
        ctx: &mut HostCallContext<'_>,
        parent: u64,
        to: String,
    ) -> RuntimeResult<Result<u64, CapError>> {
        let (table, caller, new_owner) = {
            let state = extract_host_state(ctx)?;
            let Some(table) = state.routing.cap_table.clone() else {
                return Ok(Err(CapError::Unauthorized));
            };
            let caller = caller_incarnation(&state.self_ref);
            let new_owner = match &state.routing.resolver {
                Some(r) => match r(&to) {
                    Some(v) => v,
                    None => return Ok(Err(CapError::NoSuchCapability)),
                },
                None => return Ok(Err(CapError::Unauthorized)),
            };
            (table, caller, new_owner)
        };
        let r = table.lock().unwrap().delegate(parent, caller, new_owner);
        Ok(r.map_err(cap_check_to_mirror))
    }

    /// `revoke: func(cap: capability) -> result<_, cap-error>` —
    /// revoke `cap` + transitive children.
    async fn revoke(
        &self,
        ctx: &mut HostCallContext<'_>,
        cap: u64,
    ) -> RuntimeResult<Result<(), CapError>> {
        let (table, caller) = {
            let state = extract_host_state(ctx)?;
            let Some(table) = state.routing.cap_table.clone() else {
                return Ok(Err(CapError::Unauthorized));
            };
            let caller = caller_incarnation(&state.self_ref);
            (table, caller)
        };
        let r = table.lock().unwrap().revoke(cap, caller);
        Ok(r.map_err(cap_check_to_mirror))
    }

    /// `self-ref: func() -> actor-ref` — this actor's identity.
    async fn self_ref(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<ActorRef> {
        let state = extract_host_state(ctx)?;
        Ok(ActorRef::from(state.self_ref.clone()))
    }

    /// `log: func(level: log-level, msg: string)` — minimal
    /// observability sink; routes to the girder::guest tracing
    /// target.
    async fn log(
        &self,
        _ctx: &mut HostCallContext<'_>,
        level: LogLevel,
        msg: String,
    ) -> RuntimeResult<()> {
        match level {
            LogLevel::Trace => crate::tracing_event(tracing::Level::TRACE, &msg),
            LogLevel::Debug => crate::tracing_event(tracing::Level::DEBUG, &msg),
            LogLevel::Info => crate::tracing_event(tracing::Level::INFO, &msg),
            LogLevel::Warn => crate::tracing_event(tracing::Level::WARN, &msg),
            LogLevel::Error => crate::tracing_event(tracing::Level::ERROR, &msg),
        }
        Ok(())
    }

    /// `recv: func() -> message` — loop-actor only. Blocks the
    /// fiber (host-async) until the next message. On mailbox close
    /// parks forever; the runtime cancels the `run` future when its
    /// bridge ends. D2: liveness counter reset.
    async fn recv(&self, ctx: &mut HostCallContext<'_>) -> RuntimeResult<Message> {
        // Extract the receiver + reset liveness. The mpsc recv
        // future doesn't need &mut HostState during the await, so
        // we hold the borrow across the await — HostState is Send,
        // and there's no concurrent access to a single actor's
        // store from another task by construction.
        let state = extract_host_state(ctx)?;
        state.turn_slices = 0;
        let item = match state.loop_rx.as_mut() {
            Some(rx) => rx.recv().await,
            None => None,
        };
        match item {
            Some((msg, reply)) => {
                let correlation = reply.map(|tx| {
                    let c = state.next_corr;
                    state.next_corr += 1;
                    state.pending.insert(c, tx);
                    c
                });
                let mut wm = crate::wit_message(msg);
                wm.correlation = correlation;
                Ok(Message::from(wm))
            }
            None => std::future::pending().await,
        }
    }

    /// `reply: func(correlation: correlation-id, payload: list<u8>)
    /// -> result<_, send-error>` — fulfil a previously `recv`d
    /// request via its host-assigned correlation.
    async fn reply(
        &self,
        ctx: &mut HostCallContext<'_>,
        correlation: u64,
        payload: Vec<u8>,
    ) -> RuntimeResult<Result<(), SendError>> {
        let state = extract_host_state(ctx)?;
        state.turn_slices = 0;
        match state.pending.remove(&correlation) {
            Some(tx) => {
                let _ = tx.send(Ok(payload));
                Ok(Ok(()))
            }
            None => Ok(Err(SendError::NoSuchActor)),
        }
    }
}

// ── Support helpers ─────────────────────────────────────────────

/// The calling actor's incarnation — mirror of
/// `HostState::caller_incarnation` (private on HostState).
fn caller_incarnation(self_ref: &wit::ActorRef) -> u128 {
    ((self_ref.incarnation.hi as u128) << 64) | (self_ref.incarnation.lo as u128)
}

/// Adapt `CapCheck` (private to girder-wasmtime) to the mirror
/// `CapError` variant.
fn cap_check_to_mirror(c: crate::CapCheck) -> CapError {
    match c {
        crate::CapCheck::NoSuch => CapError::NoSuchCapability,
        crate::CapCheck::Revoked => CapError::Revoked,
        crate::CapCheck::Unauthorized => CapError::Unauthorized,
    }
}

/// Route via the runtime's router — same shape as the original
/// `HostState::route` static method, but not tied to a Self borrow
/// so the future is trivially Send.
async fn route_via(
    router: Option<crate::RouteTx>,
    to: String,
    message_type: String,
    payload: Vec<u8>,
) -> Result<Vec<u8>, CallError> {
    let Some(router) = router else {
        return Err(CallError::NoSuchActor);
    };
    let (rtx, rrx) = tokio::sync::oneshot::channel();
    if router
        .send(crate::RouteRequest {
            to,
            message_type,
            payload,
            reply: rtx,
        })
        .is_err()
    {
        return Err(CallError::NoSuchActor);
    }
    match rrx.await {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(crate::RouteFail::NoSuchActor)) => Err(CallError::NoSuchActor),
        Ok(Err(crate::RouteFail::MailboxFull)) => Err(CallError::MailboxFull),
        Ok(Err(crate::RouteFail::CalleeFailed(m))) => Err(CallError::CalleeFailed(m)),
        Ok(Err(crate::RouteFail::Cancelled)) | Err(_) => Err(CallError::Cancelled),
    }
}

// ── Install helper ──────────────────────────────────────────────

/// Install the `girder:actor/host@0.1.0` interface on `linker`
/// against `component`. All handlers pull `&mut HostState` from
/// `ctx.consumer_state::<HostState>()`, populated per-call by the
/// wasmos v48 async bridge (Session 15b).
///
/// No-op if the component doesn't import the interface (matches
/// [`wasmos_runtime_wasmtime_v48::async_bridge::install_stateless_host_call`]
/// semantics).
///
/// Drop-in replacement for `bind::girder::actor::host::add_to_linker::
/// <_, HasSelf<HostState>>(&mut linker, |s| s)` in
/// `GirderEngine::linker_opts`.
pub fn install_actor_host_imports(
    engine: &wasmtime::Engine,
    linker: &mut Linker<HostState>,
    component: &Component,
) -> RuntimeResult<()> {
    let host: Arc<dyn HostCall> = Arc::new(ActorHostWasmos::new());
    wasmos_runtime_wasmtime_v48::async_bridge::install_stateless_host_call(
        engine,
        linker,
        component,
        "girder:actor/host@0.1.0",
        host,
    )
}

/// ADR-0029 Phase 6.5.e Session D (2026-09-02) — HostImports
/// composite for the wasmos-native actor instantiation flow.
/// Sibling of [`install_actor_host_imports`] but produces a
/// [`HostImports`] instead of wiring into a `wasmtime::Linker`.
///
/// Same [`ActorHostWasmos`] handler wrapper — both flows expose
/// the identical `#[host_iface]` dispatch and pull `&mut HostState`
/// via `ctx.consumer_state::<HostState>()` (populated per call by
/// either the v48 async_bridge's Session 15b consumer_state fix
/// on the external-Linker install path, or by wasmos's own
/// `ExecutionContext::with_consumer_state` slot Session A landed).
pub fn build_actor_host_imports_composite() -> wasmos_runtime_api::HostImports {
    wasmos_runtime_api::HostImports::new().register(
        "girder:actor/host@0.1.0",
        Arc::new(ActorHostWasmos::new()) as Arc<dyn HostCall>,
    )
}

// ── Session D (2026-09-02) — TurnFairness EpochCallback ────────
//
// Fires on each engine-epoch tick during a `handle()` call.
// Reads consumer_state<HostState>, checks the cancel flag,
// increments turn_slices, returns YieldAndUpdate under budget
// or Trap over budget. Mirror of the wit-bindgen path's
// per-store epoch_deadline_callback closure that used to live
// in TurnActorInstance::spawn.

/// Epoch callback backing the wasmos-native TurnActorInstance's
/// per-turn fairness reduction model (§7.4/§8.4 of the girder
/// DESIGN doc). Reads `&mut HostState` via
/// `ctx.consumer_state`; every field it touches is inside
/// HostState.
/// Session E (2026-09-02) — loop-actor liveness callback.
/// Same shape as [`TurnFairness`] but treats `turn_slices` as a
/// *liveness budget* (slices since the last visit through
/// `recv`/`reply` — the canonical progress signal). Yields every
/// slice for fairness; traps if too many slices elapse without
/// progress (`turn_slices > max_turn_slices`).
///
/// The `recv`/`reply` handlers reset `turn_slices = 0` on each
/// visit (see `crate::actor_host_wasmos::ActorHostWasmos::recv`
/// and `::reply`) — a real loop with periodic message pumping
/// keeps the counter at 0; a wedged tight loop without `recv`
/// gets killed in bounded time.
pub struct LoopLiveness;

impl wasmos_runtime_api::EpochCallback for LoopLiveness {
    fn on_tick(
        &self,
        consumer_state: Option<&mut (dyn std::any::Any + Send)>,
    ) -> RuntimeResult<wasmos_runtime_api::EpochDecision> {
        let hs = consumer_state
            .and_then(|s| s.downcast_mut::<HostState>())
            .ok_or_else(|| {
                RuntimeError::msg(
                    "LoopLiveness: no HostState in ctx.consumer_state — the wasmos-native \
                     LoopActorInstance flow must pass HostState via \
                     ExecutionContext::with_consumer_state(...)",
                )
            })?;
        if hs
            .routing
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst))
        {
            return Ok(wasmos_runtime_api::EpochDecision::Trap(
                "girder: actor killed".into(),
            ));
        }
        hs.turn_slices += 1;
        if hs.turn_slices > hs.max_turn_slices {
            return Ok(wasmos_runtime_api::EpochDecision::Trap(
                "girder: loop-actor liveness deadline".into(),
            ));
        }
        Ok(wasmos_runtime_api::EpochDecision::YieldAndUpdate(
            crate::EPOCH_SLICE,
        ))
    }
}

pub struct TurnFairness;

impl wasmos_runtime_api::EpochCallback for TurnFairness {
    fn on_tick(
        &self,
        consumer_state: Option<&mut (dyn std::any::Any + Send)>,
    ) -> RuntimeResult<wasmos_runtime_api::EpochDecision> {
        let hs = consumer_state
            .and_then(|s| s.downcast_mut::<HostState>())
            .ok_or_else(|| {
                RuntimeError::msg(
                    "TurnFairness: no HostState in ctx.consumer_state — the wasmos-native \
                     TurnActorInstance flow must pass HostState via \
                     ExecutionContext::with_consumer_state(...)",
                )
            })?;
        // Forceful-kill via routing.cancel Arc (girder's kill_actor).
        if hs
            .routing
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst))
        {
            return Ok(wasmos_runtime_api::EpochDecision::Trap(
                "girder: actor killed".into(),
            ));
        }
        hs.turn_slices += 1;
        if hs.turn_slices <= hs.max_turn_slices {
            Ok(wasmos_runtime_api::EpochDecision::YieldAndUpdate(
                crate::EPOCH_SLICE,
            ))
        } else {
            Ok(wasmos_runtime_api::EpochDecision::Trap(
                "girder: per-turn deadline".into(),
            ))
        }
    }
}

// ── Unit tests ─────────────────────────────────────────────────
//
// End-to-end parity is proven by the existing integration.rs
// c1_*/c2_*/c3_*/c8_*/c12_* tests in girder-runtime — 48
// integration tests exercise send / call / recv / reply / log /
// my-caps / delegate / revoke / self-ref end-to-end via live
// actor components, and they all pass through the new wasmos
// install path after this session's cutover.
//
// These unit tests are a faster, isolated proof of:
//   (a) the mirror types round-trip correctly through their
//       WitBridge / WitVariant / WitEnum derives (round-trip
//       for LogLevel / SendError / CallError / CapError / Lane
//       + Message field-by-field for the composite);
//   (b) the wit-bindgen `wit::*` <-> mirror `From` conversions
//       are lossless in both directions;
//   (c) the `extract_host_state` diagnostic surfaces cleanly
//       when consumer_state carries the wrong type.

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_runtime_api::{HostCallCtxImpl, Value, WitBridge, WitBridgeCtx};

    // ── Mirror-type round-trip via WitBridge ────────────────────

    #[test]
    fn send_error_variant_arms_round_trip() {
        for original in [
            SendError::MailboxFull,
            SendError::NoSuchActor,
            SendError::StaleReference,
        ] {
            let v = original.clone().to_value();
            let back = SendError::from_value(v).unwrap();
            assert_eq!(back, original);
        }
    }

    #[test]
    fn call_error_with_carrying_arm_preserves_payload() {
        let original = CallError::CalleeFailed("boom".to_string());
        let v = original.clone().to_value();
        let back = CallError::from_value(v).unwrap();
        assert_eq!(back, original);
    }

    #[test]
    fn cap_error_variant_arms_round_trip() {
        for original in [
            CapError::Revoked,
            CapError::Unauthorized,
            CapError::NoSuchCapability,
        ] {
            let v = original.clone().to_value();
            let back = CapError::from_value(v).unwrap();
            assert_eq!(back, original);
        }
    }

    #[test]
    fn log_level_enum_round_trip() {
        for original in [
            LogLevel::Trace,
            LogLevel::Debug,
            LogLevel::Info,
            LogLevel::Warn,
            LogLevel::Error,
        ] {
            let v = original.to_value();
            let back = LogLevel::from_value(v).unwrap();
            assert_eq!(back, original);
        }
    }

    #[test]
    fn lane_enum_round_trip() {
        for original in [Lane::Request, Lane::Reply] {
            let v = original.to_value();
            let back = Lane::from_value(v).unwrap();
            assert_eq!(back, original);
        }
    }

    #[test]
    fn actor_ref_record_round_trip() {
        let original = ActorRef {
            name: "svc-a".to_string(),
            incarnation: IncarnationId { hi: 0xdead, lo: 0xbeef },
        };
        let v = original.to_value();
        let back = ActorRef::from_value(v).unwrap();
        assert_eq!(back, original);
    }

    #[test]
    fn message_record_full_round_trip() {
        let original = Message {
            source: ActorRef {
                name: "src".to_string(),
                incarnation: IncarnationId { hi: 1, lo: 2 },
            },
            destination: "dst".to_string(),
            correlation: Some(42),
            message_type: "req".to_string(),
            payload: vec![0x11, 0x22, 0x33],
            metadata: vec![
                ("k1".to_string(), "v1".to_string()),
                ("k2".to_string(), "v2".to_string()),
            ],
            timestamp: 1_700_000_000,
            lane: Lane::Request,
        };
        let v = original.to_value();
        let back = Message::from_value(v).unwrap();
        assert_eq!(back, original);
    }

    #[test]
    fn message_record_with_no_correlation_and_empty_metadata() {
        let original = Message {
            source: ActorRef {
                name: "src".to_string(),
                incarnation: IncarnationId { hi: 0, lo: 0 },
            },
            destination: "dst".to_string(),
            correlation: None,
            message_type: "fire-and-forget".to_string(),
            payload: vec![],
            metadata: vec![],
            timestamp: 0,
            lane: Lane::Reply,
        };
        let v = original.to_value();
        let back = Message::from_value(v).unwrap();
        assert_eq!(back, original);
    }

    // ── wit::* <-> mirror `From` conversions ─────────────────

    #[test]
    fn send_error_from_wit_round_trip_all_arms() {
        for (mirror, wit_val) in [
            (SendError::MailboxFull, wit::SendError::MailboxFull),
            (SendError::NoSuchActor, wit::SendError::NoSuchActor),
            (SendError::StaleReference, wit::SendError::StaleReference),
        ] {
            let to_wit: wit::SendError = mirror.clone().into();
            assert!(matches!(
                (&wit_val, &to_wit),
                (wit::SendError::MailboxFull, wit::SendError::MailboxFull)
                    | (wit::SendError::NoSuchActor, wit::SendError::NoSuchActor)
                    | (wit::SendError::StaleReference, wit::SendError::StaleReference)
            ));
            let from_wit: SendError = wit_val.into();
            assert_eq!(from_wit, mirror);
        }
    }

    #[test]
    fn call_error_from_wit_preserves_carrying_arm_payload() {
        let wit_val = wit::CallError::CalleeFailed("kaboom".to_string());
        let mirror: CallError = wit_val.into();
        assert_eq!(mirror, CallError::CalleeFailed("kaboom".to_string()));
        let round_trip: wit::CallError = mirror.into();
        match round_trip {
            wit::CallError::CalleeFailed(s) => assert_eq!(s, "kaboom"),
            other => panic!("unexpected arm: {other:?}"),
        }
    }

    #[test]
    fn actor_ref_from_wit_preserves_all_fields() {
        let wit_val = wit::ActorRef {
            name: "svc".to_string(),
            incarnation: wit::IncarnationId { hi: 5, lo: 6 },
        };
        let mirror: ActorRef = wit_val.into();
        assert_eq!(mirror.name, "svc");
        assert_eq!(mirror.incarnation.hi, 5);
        assert_eq!(mirror.incarnation.lo, 6);
        let round_trip: wit::ActorRef = mirror.into();
        assert_eq!(round_trip.name, "svc");
        assert_eq!(round_trip.incarnation.hi, 5);
        assert_eq!(round_trip.incarnation.lo, 6);
    }

    #[test]
    fn message_from_wit_preserves_all_fields_incl_metadata() {
        let wit_msg = wit::Message {
            source: wit::ActorRef {
                name: "s".to_string(),
                incarnation: wit::IncarnationId { hi: 7, lo: 8 },
            },
            destination: "d".to_string(),
            correlation: Some(99),
            message_type: "mt".to_string(),
            payload: vec![1u8, 2, 3, 4],
            metadata: vec![("a".to_string(), "1".to_string())],
            timestamp: 1234,
            lane: wit::Lane::Reply,
        };
        let mirror: Message = wit_msg.into();
        assert_eq!(mirror.destination, "d");
        assert_eq!(mirror.correlation, Some(99));
        assert_eq!(mirror.metadata, vec![("a".to_string(), "1".to_string())]);
        assert_eq!(mirror.timestamp, 1234);
        assert_eq!(mirror.lane, Lane::Reply);
        assert_eq!(mirror.payload, vec![1u8, 2, 3, 4]);
    }

    // ── extract_host_state diagnostic surface ────────────────

    /// Stub ctx that never populates consumer_state (returns None)
    /// — proves the diagnostic path when the store data isn't
    /// HostState.
    struct EmptyConsumerCtx;
    impl HostCallCtxImpl for EmptyConsumerCtx {
        fn new_host_resource(
            &mut self,
            _: &str,
            _: &str,
            _: u32,
        ) -> RuntimeResult<Value> {
            unreachable!()
        }
        fn resource_rep(&mut self, _: &Value) -> RuntimeResult<u32> {
            unreachable!()
        }
        // consumer_state defaults to returning None per the trait
        // default; that's the "wrong / missing" path this test
        // exercises.
    }

    #[test]
    fn extract_host_state_errors_with_diagnostic_when_missing() {
        let mut stub = EmptyConsumerCtx;
        let mut ctx = HostCallContext::new(&mut stub);
        let err = match extract_host_state(&mut ctx) {
            Ok(_) => panic!("expected error when consumer_state is empty"),
            Err(e) => e,
        };
        let msg = err.to_string();
        assert!(msg.contains("HostState"), "err: {msg}");
        assert!(msg.contains("ctx.consumer_state"), "err: {msg}");
        assert!(msg.contains("install_stateless_host_call"), "err: {msg}");
    }

    // ── Trait-shape lockdown: WitBridge + WitBridgeCtx both impl'd
    // ── on every mirror type (the D2 slice 3b restructure forces
    // ── this; regression guard). ───────────────────────────────

    fn assert_wit_bridge<T: WitBridge + WitBridgeCtx>() {}

    #[test]
    fn mirror_types_implement_wit_bridge_and_wit_bridge_ctx() {
        assert_wit_bridge::<SendError>();
        assert_wit_bridge::<CallError>();
        assert_wit_bridge::<CapError>();
        assert_wit_bridge::<LogLevel>();
        assert_wit_bridge::<Lane>();
        assert_wit_bridge::<IncarnationId>();
        assert_wit_bridge::<ActorRef>();
        assert_wit_bridge::<Message>();
    }
}
