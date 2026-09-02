//! Wasmtime 44 integration (DESIGN.md §10).
//!
//! M0: Engine/Config (§10.4), component instantiation, the generated host
//! import surface (S0 `host` interface), and the turn-based drive
//! (`init` + `handle`). Host imports are M0 stubs — the echo fixture's
//! `handle` calls none of them; real impls land with messaging (M1+).

// `deny` (not `forbid`) so the single, documented SIR producer fill
// (§13.3 lifecycle: allocate→fill→seal) can opt in locally; everything else
// stays unsafe-free.
#![deny(unsafe_code)]

use girder_core::{ActorName, FailureClass, IncarnationId};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};
use wasmtime::{Module, SharedMemory};

/// Generated bindings for `wit/actor.wit`, world `turn-actor` (S0).
/// `async: true` so exports run on a fiber and host imports can suspend it
/// (§10.3). Path is relative to this crate's manifest dir.
pub mod bind {
    wasmtime::component::bindgen!({
        world: "turn-actor",
        path: "../../wit/actor.wit",
        imports: { default: async },
        exports: { default: async },
        // Actors run as `tokio::spawn`ed tasks (one per actor, §5.4) on a
        // multi-thread runtime (M1), so generated futures must be Send.
        require_store_data_send: true,
    });
}

/// B1: the opt-in long-running loop flavor (§5.4) — exports `run`, drives its
/// own `recv`/`reply`. Reuses the *same* generated `host`/`types` via `with`,
/// so `HostState`'s single `Host` impl serves both worlds (no duplicate
/// trait, one set of types).
pub mod bind_loop {
    wasmtime::component::bindgen!({
        world: "loop-actor",
        path: "../../wit/actor.wit",
        imports: { default: async },
        exports: { default: async },
        require_store_data_send: true,
        with: {
            "girder:actor/types": crate::bind::girder::actor::types,
            "girder:actor/host": crate::bind::girder::actor::host,
        },
    });
}

/// T1 (spike S5 / DESIGN v0.9 §11): the `tvm-actor` world — a turn-actor
/// (same `init`/`handle` contract) that ALSO imports the tvm-wasm memory
/// substrate (`tvm:memory/{manager,bytes}`). Girder's `host`/`types` are
/// reused via `with` (single `Host` impl, like B1); the tvm interfaces are
/// reused from `tvm_wasmtime::bindings` and provided by
/// `tvm_wasmtime::add_shared_to_linker` — no duplicate trait impls. WIT path
/// `wit-tvm/` carries the composed world + deps (girder-actor symlinked to
/// the canonical contract, tvm-memory vendored from tvm-wasm).
pub mod bind_tvm {
    wasmtime::component::bindgen!({
        world: "tvm-actor",
        path: "../../wit-tvm",
        imports: { default: async },
        exports: { default: async },
        require_store_data_send: true,
        with: {
            "girder:actor/types": crate::bind::girder::actor::types,
            "girder:actor/host": crate::bind::girder::actor::host,
            "tvm:memory/types": tvm_wasmtime::bindings::tvm::memory::types,
            "tvm:memory/manager": tvm_wasmtime::bindings::tvm::memory::manager,
            "tvm:memory/bytes": tvm_wasmtime::bindings::tvm::memory::bytes,
        },
    });
}

/// S12: generated bindings for `wit-control/`, world `control` — the
/// supervision-**policy** component the supervisor consults (D5), which since
/// #2b also *imports* `girder:host/ctl` to drive mechanism (one-for-all). The
/// exports run async (fiber); the host import is **sync** (it just calls a
/// fast, non-blocking registry primitive via the [`ControlDriver`]).
pub mod bind_control {
    wasmtime::component::bindgen!({
        world: "control",
        path: "../../wit-control",
        exports: { default: async },
        require_store_data_send: true,
    });
}

/// T1: re-exported so `girder-runtime` (which depends on this crate, not
/// tvm-wasmtime directly) can own/clone the shared substrate.
pub use tvm_wasmtime::SharedTvmHost;
/// S6-B (spike S6 D2): the *raw imports* fast path needs `AsMut<TvmHost>`
/// (no shared variant upstream), so raw-tvm actors own a per-actor host.
pub use tvm_wasmtime::TvmHost;

use bind::girder::actor::types as wit;

// ADR-0029 Phase 6.5.e Session 1 (2026-09-02) — wasmos-native
// install path for the control-actor's `girder:host/ctl@0.1.0`
// import. Retires the wit-bindgen `Host` impl on ControlHostState
// (deleted below) in favour of `#[host_iface(sync)]` on
// `ControlCtlHost` routed through the wasmos v48 sync bridge.
pub mod control_ctl_wasmos;

/// Per-actor enforcement limits (§13.2 / §7.4), derived from `Budgets`.
#[derive(Clone, Copy, Debug)]
pub struct ActorLimits {
    pub max_memory_bytes: usize,
    pub max_turn_slices: u64,
    /// E1: outstanding tvm-region bytes for the per-actor wrapper.
    /// 0 = unlimited (preserves pre-E1 graceful-fault behaviour).
    pub max_tvm_outstanding_bytes: u64,
}

/// A guest-initiated `call`, routed back to the runtime (decouples this crate
/// from `girder-runtime`; the runtime owns the registry).
pub struct RouteRequest {
    pub to: String,
    pub message_type: String,
    pub payload: Vec<u8>,
    pub reply: tokio::sync::oneshot::Sender<Result<Vec<u8>, RouteFail>>,
}

#[derive(Debug)]
pub enum RouteFail {
    NoSuchActor,
    MailboxFull,
    CalleeFailed(String),
    Cancelled,
}

pub type RouteTx = tokio::sync::mpsc::UnboundedSender<RouteRequest>;

/// Full Managed capability model (§9.2/§9.3). Host-side, per-runtime; shared
/// into every actor's `RoutingCtx` so delegation crosses actors and
/// revocation is global. **Ownership is incarnation-scoped (A2):** a handle
/// is bound to the owning *incarnation*, not the actor name. The caller's
/// incarnation is host-established from `self_ref` (a guest cannot lie about
/// it), so handles are unforgeable; and because a restart mints a new
/// incarnation (§5.2/§8.5), a capability owned by a dead incarnation is
/// automatically unusable — caps do not survive restart. The owner's
/// re-granted roots are re-minted for the new incarnation by the supervisor
/// from the persisted `SpawnSpec`.
#[derive(Default)]
pub struct CapTable {
    map: HashMap<u64, CapEntry>,
    next: u64,
}

struct CapEntry {
    target: String, // the actor this capability authorizes calling
    owner: u128,    // the *incarnation* that may use it (A2)
    revoked: bool,
    children: Vec<u64>,
}

/// Why a capability check failed (§9.3).
pub enum CapCheck {
    NoSuch,
    Revoked,
    Unauthorized,
}

impl CapTable {
    fn fresh(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Mint a root capability owned by incarnation `owner`, authorizing calls
    /// to `target`.
    pub fn mint_root(&mut self, target: &str, owner: u128) -> u64 {
        let id = self.fresh();
        self.map.insert(
            id,
            CapEntry {
                target: target.to_string(),
                owner,
                revoked: false,
                children: Vec::new(),
            },
        );
        id
    }

    /// Verify `cap` is usable by incarnation `caller` to call `target` (§9).
    pub fn check(&self, cap: u64, caller: u128, target: &str) -> Result<(), CapCheck> {
        let e = self.map.get(&cap).ok_or(CapCheck::NoSuch)?;
        if e.revoked {
            return Err(CapCheck::Revoked);
        }
        if e.owner != caller || (e.target != target && e.target != "*") {
            return Err(CapCheck::Unauthorized);
        }
        Ok(())
    }

    /// Mint a scoped child of `parent` owned by incarnation `new_owner`
    /// (§9.2). Same target (scope cannot broaden); `caller` must own an
    /// Active `parent`.
    pub fn delegate(
        &mut self,
        parent: u64,
        caller: u128,
        new_owner: u128,
    ) -> Result<u64, CapCheck> {
        let target = {
            let p = self.map.get(&parent).ok_or(CapCheck::NoSuch)?;
            if p.revoked {
                return Err(CapCheck::Revoked);
            }
            if p.owner != caller {
                return Err(CapCheck::Unauthorized);
            }
            p.target.clone()
        };
        let id = self.fresh();
        self.map.insert(
            id,
            CapEntry {
                target,
                owner: new_owner,
                revoked: false,
                children: Vec::new(),
            },
        );
        self.map.get_mut(&parent).unwrap().children.push(id);
        Ok(id)
    }

    /// Revoke `cap` and every transitive descendant (DFS, §9.3). `caller`
    /// must own `cap`. Idempotent.
    pub fn revoke(&mut self, cap: u64, caller: u128) -> Result<(), CapCheck> {
        match self.map.get(&cap) {
            None => return Err(CapCheck::NoSuch),
            Some(e) if e.owner != caller => return Err(CapCheck::Unauthorized),
            Some(_) => {}
        }
        let mut stack = vec![cap];
        while let Some(id) = stack.pop() {
            if let Some(e) = self.map.get_mut(&id) {
                e.revoked = true;
                stack.extend(e.children.iter().copied());
            }
        }
        Ok(())
    }
}

/// Resolves an actor name to its *current* incarnation (A2 / spike S3). The
/// runtime builds this capturing its registry; this crate only calls it, so
/// there is no `girder-wasmtime → girder-runtime` dependency and no async
/// channel — `delegate` needs the target's live incarnation synchronously.
pub type IncResolver = Arc<dyn Fn(&str) -> Option<u128> + Send + Sync>;

/// Routing + capability context injected per actor (§9). Default = no router,
/// `Unmanaged` (the MVP critical path: zero host capability code).
#[derive(Clone, Default)]
pub struct RoutingCtx {
    pub router: Option<RouteTx>,
    pub mode: Option<girder_core::CapabilityMode>,
    /// MVP enforced-grants (§9.4): `call:<to>`/`call:*` name patterns.
    pub grants: Vec<String>,
    /// Full model (§9.2/§9.3): shared host capability table + this actor's
    /// root capability handles (from `SpawnSpec`).
    pub cap_table: Option<Arc<Mutex<CapTable>>>,
    pub my_caps: Vec<u64>,
    /// Name → current incarnation, for `delegate` (A2 / S3).
    pub resolver: Option<IncResolver>,
    /// Forceful-kill flag (`Runtime::kill_actor`). The epoch-deadline callback
    /// polls it and traps the in-flight turn, freeing a CPU-bound actor's core
    /// promptly. `None` (the default) = not killable mid-turn.
    pub cancel: Option<Arc<AtomicBool>>,
}

/// Per-store host state.
pub struct HostState {
    pub self_ref: wit::ActorRef,
    /// Epoch slices consumed by the current turn (reset each turn). The epoch
    /// callback yields under budget and traps over it (§7.4/§8.4).
    turn_slices: u64,
    max_turn_slices: u64,
    /// Linear-memory budget (§13.2). `mem_tripped` lets a fatal error be
    /// classified `ResourceExhausted` rather than a plain `Trap` (§8.4).
    max_memory_bytes: usize,
    mem_tripped: bool,
    /// §9 capability context for guest-initiated `call`.
    routing: RoutingCtx,
    /// B1 loop-actor only: the guest-facing inbox the runtime bridges the
    /// real mailbox into, plus pending request/reply oneshots keyed by a
    /// host-assigned correlation. `None`/empty for turn-based actors (they
    /// never call `recv`/`reply`).
    loop_rx: Option<tokio::sync::mpsc::Receiver<LoopMsg>>,
    pending: HashMap<u64, LoopReply>,
    next_corr: u64,
    /// T1 (spike S5) + E1: the tvm-wasm memory substrate, wrapped per-actor.
    /// The wrapper's *inner* `SharedTvmHost` is cloned from the runtime's
    /// single substrate (cross-actor shared regions — the point of
    /// `SharedTvmHost`); the *outer* per-actor accounting is private. A
    /// `TvmBudget::unlimited` wrapper (the default) is byte-for-byte
    /// equivalent to a bare `SharedTvmHost` on every path — so non-tvm
    /// actors pay nothing.
    tvm: tvm_wasmtime::PerActorTvmHost,
    /// Sandboxed WASI 0.2 context for `ExecMode::TurnWasi` actors only (no
    /// preopens, no env — randomness/clocks/stderr only). Present on every
    /// HostState (cheap default) but only reachable from the guest when the
    /// TurnWasi linker binds `wasi:*`; other actors never import it.
    wasi: wasmtime_wasi::WasiCtx,
    wasi_table: wasmtime::component::ResourceTable,
}

impl wasmtime_wasi::WasiView for HostState {
    fn ctx(&mut self) -> wasmtime_wasi::WasiCtxView<'_> {
        wasmtime_wasi::WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.wasi_table,
        }
    }
}

/// Where a loop-actor's reply goes (the original caller's oneshot).
pub type LoopReply = tokio::sync::oneshot::Sender<Result<Vec<u8>, girder_core::CallError>>;
/// One item bridged from the real mailbox into a loop actor's `recv`.
pub type LoopMsg = (girder_core::Message, Option<LoopReply>);
/// Runtime → loop-actor inbox sender (the bridge end).
pub type LoopInboxTx = tokio::sync::mpsc::Sender<LoopMsg>;

impl HostState {
    pub fn new(name: &ActorName, incarnation: IncarnationId, limits: ActorLimits) -> Self {
        Self {
            self_ref: wit::ActorRef {
                name: name.0.clone(),
                incarnation: wit::IncarnationId {
                    hi: (incarnation.0 >> 64) as u64,
                    lo: incarnation.0 as u64,
                },
            },
            turn_slices: 0,
            max_turn_slices: limits.max_turn_slices,
            max_memory_bytes: limits.max_memory_bytes,
            mem_tripped: false,
            routing: RoutingCtx::default(),
            loop_rx: None,
            pending: HashMap::new(),
            next_corr: 1,
            // Default = unlimited budget on a fresh substrate (the pre-E1
            // shape, zero-overhead). Actors that need the shared substrate
            // call `.with_tvm(shared, budget)` to plug in the runtime's
            // own `SharedTvmHost` and any per-actor enforcement.
            tvm: tvm_wasmtime::PerActorTvmHost::new(
                tvm_wasmtime::SharedTvmHost::new(),
                tvm_wasmtime::TvmBudget::unlimited(),
            ),
            // Sandboxed: stderr for guest logging, but no preopens, no env, no
            // args, no network. randomness + clocks are always available.
            wasi: wasmtime_wasi::WasiCtxBuilder::new()
                .inherit_stderr()
                .build(),
            wasi_table: wasmtime::component::ResourceTable::new(),
        }
    }

    pub fn with_routing(mut self, routing: RoutingCtx) -> Self {
        self.routing = routing;
        self
    }

    /// T1 + E1: install the runtime's shared tvm substrate plus this actor's
    /// budget (0 = unlimited, pre-E1 default; non-zero = per-actor outstanding
    /// bytes cap, overrun classified as `ResourceExhausted`). Sharing one
    /// `SharedTvmHost` across actors is what makes a region written by one
    /// actor visible to another; the per-actor wrapper keeps an untrusted
    /// actor from exhausting the substrate for its trusted neighbours.
    pub fn with_tvm(
        mut self,
        tvm: tvm_wasmtime::SharedTvmHost,
        max_tvm_outstanding_bytes: u64,
    ) -> Self {
        let budget = if max_tvm_outstanding_bytes == 0 {
            tvm_wasmtime::TvmBudget::unlimited()
        } else {
            tvm_wasmtime::TvmBudget::outstanding_bytes(max_tvm_outstanding_bytes)
        };
        self.tvm = tvm_wasmtime::PerActorTvmHost::new(tvm, budget);
        self
    }

    /// Loop-actor only: install the bridged inbox (B1).
    pub fn with_loop_inbox(mut self, rx: tokio::sync::mpsc::Receiver<LoopMsg>) -> Self {
        self.loop_rx = Some(rx);
        self
    }
}

/// T1 + E1: lets `tvm_wasmtime::add_per_actor_to_linker::<HostState>`
/// project the store data to the per-actor tvm wrapper (which itself
/// wraps the runtime's shared substrate). The per-actor wrapper is
/// `TvmBudget::unlimited` by default, so this is a zero-overhead
/// replacement for `add_shared_to_linker` until an embedder sets a
/// non-zero `max_tvm_outstanding_bytes` budget on a `SpawnSpec`.
impl AsMut<tvm_wasmtime::PerActorTvmHost> for HostState {
    fn as_mut(&mut self) -> &mut tvm_wasmtime::PerActorTvmHost {
        &mut self.tvm
    }
}

impl wasmtime::ResourceLimiter for HostState {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.max_memory_bytes {
            self.mem_tripped = true;
            Ok(false)
        } else {
            Ok(true)
        }
    }
    fn table_growing(
        &mut self,
        _current: usize,
        _desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(true)
    }
}

// S0 `host` interface. M0 stubs: the echo path invokes none of these; they
// exist to satisfy the linker. Real impls arrive with the runtime (M1+).
impl bind::girder::actor::host::Host for HostState {
    async fn send(
        &mut self,
        _to: String,
        _message_type: String,
        _payload: Vec<u8>,
    ) -> Result<(), wit::SendError> {
        Err(wit::SendError::NoSuchActor)
    }

    /// Guest-initiated request/reply (§9). `Managed` mode enforces that the
    /// caller holds `call:<to>` (or `call:*`) before routing — unforgeably,
    /// host-side. `Unmanaged` skips the check entirely (zero overhead). The
    /// guest contract is identical in both modes (S2 MVP form).
    async fn call(
        &mut self,
        to: String,
        message_type: String,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, wit::CallError> {
        if self.routing.mode == Some(girder_core::CapabilityMode::Managed) {
            let want = format!("call:{to}");
            let ok = self
                .routing
                .grants
                .iter()
                .any(|g| g == &want || g == "call:*");
            if !ok {
                // A3: typed (was a `callee-failed` marker string).
                return Err(wit::CallError::Unauthorized);
            }
        }
        Self::route(self.routing.router.clone(), to, message_type, payload).await
    }

    /// Full Managed model (§9.2/§9.3): the host verifies `cap` is Active and
    /// owned by this caller and authorizes `to` *before* routing. The handle
    /// is unforgeable — the caller's name is host-established, so knowing the
    /// integer is not enough.
    async fn call_cap(
        &mut self,
        cap: u64,
        to: String,
        message_type: String,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, wit::CallError> {
        let Some(table) = self.routing.cap_table.clone() else {
            return Err(wit::CallError::CalleeFailed(
                "girder: call-cap requires Managed mode".into(),
            ));
        };
        let caller = self.caller_incarnation();
        // Scope the lock: never held across the await.
        let verdict = table.lock().unwrap().check(cap, caller, &to);
        match verdict {
            Ok(()) => {}
            // A3: typed call-error cases (were `callee-failed` markers).
            Err(CapCheck::Revoked) => return Err(wit::CallError::Revoked),
            Err(CapCheck::Unauthorized) => return Err(wit::CallError::Unauthorized),
            Err(CapCheck::NoSuch) => return Err(wit::CallError::Unauthorized),
        }
        Self::route(self.routing.router.clone(), to, message_type, payload).await
    }

    async fn my_caps(&mut self) -> Vec<u64> {
        self.routing.my_caps.clone()
    }

    async fn delegate(&mut self, parent: u64, to: String) -> Result<u64, wit::CapError> {
        let table = self
            .routing
            .cap_table
            .clone()
            .ok_or(wit::CapError::Unauthorized)?;
        let caller = self.caller_incarnation();
        // Resolve the target's *current* incarnation (A2 / S3): the child is
        // bound to it, so it dies if the target later restarts.
        let new_owner = match &self.routing.resolver {
            Some(r) => r(&to).ok_or(wit::CapError::NoSuchCapability)?,
            None => return Err(wit::CapError::Unauthorized),
        };
        let r = table.lock().unwrap().delegate(parent, caller, new_owner);
        r.map_err(cap_check_to_wit)
    }

    async fn revoke(&mut self, cap: u64) -> Result<(), wit::CapError> {
        let table = self
            .routing
            .cap_table
            .clone()
            .ok_or(wit::CapError::Unauthorized)?;
        let caller = self.caller_incarnation();
        let r = table.lock().unwrap().revoke(cap, caller);
        r.map_err(cap_check_to_wit)
    }

    async fn self_ref(&mut self) -> wit::ActorRef {
        self.self_ref.clone()
    }

    async fn log(&mut self, level: wit::LogLevel, msg: String) {
        match level {
            wit::LogLevel::Trace => tracing_event(tracing::Level::TRACE, &msg),
            wit::LogLevel::Debug => tracing_event(tracing::Level::DEBUG, &msg),
            wit::LogLevel::Info => tracing_event(tracing::Level::INFO, &msg),
            wit::LogLevel::Warn => tracing_event(tracing::Level::WARN, &msg),
            wit::LogLevel::Error => tracing_event(tracing::Level::ERROR, &msg),
        }
    }

    /// B1: block (host-async, suspends the fiber, §5.4/§10.3) until the next
    /// message. On mailbox close (shutdown/restart) we *park forever* — the
    /// runtime cancels the `run` future when its bridge ends, which is the
    /// graceful loop-actor termination path (`recv`'s `-> message` signature
    /// has no way to signal "closed").
    ///
    /// D2: reset the liveness counter — `recv` is the canonical loop-actor
    /// progress signal, and the loop driver's epoch callback uses
    /// `turn_slices` to detect a tight-loop hang. Any visit through `recv`
    /// proves the actor isn't wedged in a no-await spin.
    async fn recv(&mut self) -> wit::Message {
        self.turn_slices = 0;
        let item = match self.loop_rx.as_mut() {
            Some(rx) => rx.recv().await,
            None => None,
        };
        match item {
            Some((msg, reply)) => {
                let correlation = reply.map(|tx| {
                    let c = self.next_corr;
                    self.next_corr += 1;
                    self.pending.insert(c, tx);
                    c
                });
                let mut wm = wit_message(msg);
                wm.correlation = correlation;
                wm
            }
            None => std::future::pending().await,
        }
    }

    /// B1: fulfil a previously `recv`d request by its host-assigned
    /// correlation. Unknown/duplicate correlation → `no-such-actor` (the
    /// caller is already gone or it was fire-and-forget).
    ///
    /// D2: same liveness reset as [`recv`](Self::recv) — `reply` is the
    /// other half of the canonical recv/reply progress pair.
    async fn reply(&mut self, correlation: u64, payload: Vec<u8>) -> Result<(), wit::SendError> {
        self.turn_slices = 0;
        match self.pending.remove(&correlation) {
            Some(tx) => {
                let _ = tx.send(Ok(payload));
                Ok(())
            }
            None => Err(wit::SendError::NoSuchActor),
        }
    }
}

impl HostState {
    /// The calling actor's *incarnation* — host-established at spawn from
    /// `self_ref` (a guest cannot lie about it). This is what makes
    /// capability handles unforgeable *and* incarnation-scoped: a restart
    /// mints a new incarnation, so handles owned by the dead one stop
    /// verifying (§5.2/§8.5, A2).
    fn caller_incarnation(&self) -> u128 {
        ((self.self_ref.incarnation.hi as u128) << 64) | (self.self_ref.incarnation.lo as u128)
    }

    /// Shared routing tail for `call` / `call-cap` (authorization already
    /// done). Never holds a lock across this await.
    // Takes the router by value (not `&self`) so the returned future does not
    // borrow `HostState` across the await. That keeps the future `Send` even
    // when the store data is only `Send` and not `Sync` — which it is once a
    // `TurnWasi` actor's non-Sync `WasiCtx` lives in `HostState`.
    async fn route(
        router: Option<RouteTx>,
        to: String,
        message_type: String,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, wit::CallError> {
        let Some(router) = router else {
            return Err(wit::CallError::NoSuchActor);
        };
        let (rtx, rrx) = tokio::sync::oneshot::channel();
        if router
            .send(RouteRequest {
                to,
                message_type,
                payload,
                reply: rtx,
            })
            .is_err()
        {
            return Err(wit::CallError::NoSuchActor);
        }
        match rrx.await {
            Ok(Ok(bytes)) => Ok(bytes),
            Ok(Err(RouteFail::NoSuchActor)) => Err(wit::CallError::NoSuchActor),
            Ok(Err(RouteFail::MailboxFull)) => Err(wit::CallError::MailboxFull),
            Ok(Err(RouteFail::CalleeFailed(m))) => Err(wit::CallError::CalleeFailed(m)),
            Ok(Err(RouteFail::Cancelled)) | Err(_) => Err(wit::CallError::Cancelled),
        }
    }
}

fn cap_check_to_wit(c: CapCheck) -> wit::CapError {
    match c {
        CapCheck::NoSuch => wit::CapError::NoSuchCapability,
        CapCheck::Revoked => wit::CapError::Revoked,
        CapCheck::Unauthorized => wit::CapError::Unauthorized,
    }
}

fn tracing_event(level: tracing::Level, msg: &str) {
    match level {
        tracing::Level::TRACE => tracing::trace!(target: "girder::guest", "{msg}"),
        tracing::Level::DEBUG => tracing::debug!(target: "girder::guest", "{msg}"),
        tracing::Level::INFO => tracing::info!(target: "girder::guest", "{msg}"),
        tracing::Level::WARN => tracing::warn!(target: "girder::guest", "{msg}"),
        tracing::Level::ERROR => tracing::error!(target: "girder::guest", "{msg}"),
    }
}

/// Shared, compiled-once engine + component (§10.4: `Component` is
/// `Send + Sync`; per-actor cost is instantiation only).
/// Epoch ticker period — the runtime's reduction clock (§7.4).
const EPOCH_PERIOD: std::time::Duration = std::time::Duration::from_millis(1);
/// Epochs a running guest may consume before it yields back to Tokio.
const EPOCH_SLICE: u64 = 5;

/// Owns the epoch heartbeat thread and stops + joins it when the last
/// [`GirderEngine`] clone is dropped (graceful shutdown — no detached thread
/// outliving the runtime).
struct Ticker {
    running: Arc<AtomicBool>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.handle.lock().unwrap().take() {
            let _ = h.join();
        }
    }
}

#[derive(Clone)]
pub struct GirderEngine {
    engine: Engine,
    /// Compile-once cache (§10.4): `Component` is `Send + Sync` and cheap to
    /// clone; spawning N actors from one module must not recompile N times.
    components: Arc<Mutex<HashMap<String, Component>>>,
    /// Compile-once cache for core modules (the SIR path, §13.3).
    modules: Arc<Mutex<HashMap<String, Module>>>,
    /// Whether §7.4 epoch preemption is active. `false` only for the fairness
    /// demonstration (the cooperative-starvation counterfactual).
    preempt: bool,
    /// Kept solely so the epoch thread is stopped + joined on last-clone drop.
    _ticker: Option<Arc<Ticker>>,
}

impl GirderEngine {
    /// Production constructor: §7.4 epoch preemption ON, on-demand allocation.
    pub fn new() -> wasmtime::Result<Self> {
        Self::build_with(true, false)
    }

    /// Opt-in pooling allocator (A4): cheap spawn/churn at the "thousands of
    /// actors" scale (§10.4/§18). Pre-reserves bounded *virtual* space, so it
    /// is **not** the default (a multi-`Runtime` process must stay safe — the
    /// lesson from the integration-suite mmap blow-up). One pooled engine per
    /// process is fine.
    pub fn new_pooled() -> wasmtime::Result<Self> {
        Self::build_with(true, true)
    }

    /// Build with preemption optionally disabled. `preempt = false` exists to
    /// *demonstrate* the starvation it prevents (see `examples/fairness`);
    /// never use it in production.
    pub fn build(preempt: bool) -> wasmtime::Result<Self> {
        Self::build_with(preempt, false)
    }

    fn build_with(preempt: bool, pooled: bool) -> wasmtime::Result<Self> {
        let mut config = Config::new();
        // async is always available in wasmtime 44 (the old `async_support`
        // toggle is deprecated/no-op).
        //
        // M2 (§7.4): epoch interruption drives cooperative preemption — each
        // store yields back to Tokio every `EPOCH_SLICE` epochs (the
        // reduction-count equivalent) so a CPU-bound actor cannot starve its
        // worker. A background ticker advances the epoch every `EPOCH_PERIOD`.
        if preempt {
            config.epoch_interruption(true);
        }
        config.memory_init_cow(true);
        // M3/SIR (§13.3): enable the shared-memory *type* so the SIR core
        // module can import a shared region. Used for shared **immutable**
        // memory only — no atomics, no wasi-threads (§2.3). Harmless for the
        // component path (components never import a shared memory).
        config.wasm_threads(true);
        config.shared_memory(true);
        // S6-C perf tuning (spike S6 D2; the `s6c_engine_config_experiment`
        // module de-risked exactly this composition — P1 builds on-demand+
        // pooled, P2 SIR `SharedMemory` still works, P4 §7.4 preemption
        // survives). These mirror tvm-wasm's `imported_region_engine_config`
        // so imported-region actors (S6-C) get true zero-copy *speed*, not
        // just zero-copy correctness: with `max == min` memory types
        // (`ImportedRegion`), `memory_may_move(false)` lets the JIT hoist the
        // memory base pointer out of hot loops (LICM) and reserve exactly the
        // declared bytes. Safe and correctness-neutral for every other flavor
        // (component/loop/SIR/raw) — validated by the full suite staying
        // green. Determinism (§11.1) unaffected (no clock/random).
        config.memory_may_move(false);
        config.wasm_multi_memory(true);
        config.wasm_custom_page_sizes(true);
        // The opt-in `TurnWasi` flavor hosts C++ guests built with wasi-sdk's
        // `-fwasm-exceptions`: enable the exception-handling proposal so such
        // modules parse/run. It allocates exception objects on
        // the GC heap, so GC must be on too. Harmless for every other actor
        // (modules that use no EH/GC instructions are unaffected).
        config.wasm_gc(true);
        config.wasm_exceptions(true);
        // §10.4: allocation strategy. Default is **on-demand** (correctness-
        // identical to pooling; M0 proved it). The pooling allocator makes
        // spawn/churn cheap at the "thousands of actors" scale (§18) but
        // pre-reserves `total_slots * max_slot_size` of *virtual* address
        // space — pathological when several `Runtime`s share one process
        // (e.g. a parallel test binary: N engines × that reservation → mmap
        // failure). So pooling is a deliberate opt-in scale knob, not the
        // default; its real numbers come from the §17 benchmark (still
        // deferred per §10.4). Spawn cost is amortized in practice (spawn
        // once, dispatch many), so the §2.1 speedup gate is unaffected.
        if pooled {
            // Bounded so a single engine's virtual reservation is sane
            // (≈ total_memories × max_memory_size ≈ 16 GiB here — fine for
            // one engine/process; the old blow-up was *many* engines in a
            // parallel test binary). Sized for ≥10k concurrent actors;
            // real numbers still come from the §17 benchmark.
            // Sized for ≥10k actors; `max_memory_size` must clear the
            // cargo-component fixture's ~1.06 MiB linear-memory minimum, so
            // 2 MiB (with headroom). Single-engine virtual reservation ≈
            // 12k × 2 MiB ≈ 24 GiB — fine for one engine/process (lazily
            // committed); real numbers still come from the §17 benchmark.
            let mut pool = wasmtime::PoolingAllocationConfig::new();
            pool.total_component_instances(12_000);
            pool.total_core_instances(12_000);
            pool.total_memories(12_000);
            pool.total_tables(12_000);
            pool.total_stacks(12_000);
            pool.max_component_instance_size(1 << 21);
            pool.max_core_instance_size(1 << 21);
            pool.max_memory_size(2 << 20);
            pool.table_elements(8_192);
            config.allocation_strategy(wasmtime::InstanceAllocationStrategy::Pooling(pool));
        }
        let engine = Engine::new(&config)?;

        // Epoch heartbeat, owned by a `Ticker` so it is stopped + joined when
        // the last `GirderEngine` clone drops (no detached thread leak).
        let ticker = if preempt {
            let running = Arc::new(AtomicBool::new(true));
            let stop = running.clone();
            let eng = engine.clone();
            let handle = std::thread::Builder::new()
                .name("girder-epoch".into())
                .spawn(move || {
                    // Exits within one EPOCH_PERIOD of `running` clearing.
                    while stop.load(Ordering::Relaxed) {
                        std::thread::sleep(EPOCH_PERIOD);
                        eng.increment_epoch();
                    }
                })
                .expect("spawn epoch ticker");
            Some(Arc::new(Ticker {
                running,
                handle: Mutex::new(Some(handle)),
            }))
        } else {
            None
        };

        Ok(Self {
            engine,
            components: Arc::new(Mutex::new(HashMap::new())),
            modules: Arc::new(Mutex::new(HashMap::new())),
            preempt,
            _ticker: ticker,
        })
    }

    /// Borrow the underlying `wasmtime::Engine`. Needed by external
    /// integrators that wire their own `Linker` / `Store` lifecycle for
    /// host-imported core modules whose surface is bigger than SIR
    /// (e.g. Fiji's libjvm.wasm: ~52 imports incl. wasi:* + env:*).
    /// Reuses Girder's configured engine (epoch preemption, multi-memory,
    /// shared memory, etc.) without bypassing it.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Whether epoch preemption (§7.4) is active. Integrators that drive
    /// their own `Store` must set `store.set_epoch_deadline` when this is
    /// true; instantiation traps otherwise.
    pub fn preempt(&self) -> bool {
        self.preempt
    }

    /// Compile once, reuse (§10.4). Subsequent spawns of the same module clone
    /// the cached `Component` and only pay instantiation cost.
    pub fn load_component(&self, path: &str) -> wasmtime::Result<Component> {
        if let Some(c) = self.components.lock().unwrap().get(path) {
            return Ok(c.clone());
        }
        let c = Component::from_file(&self.engine, path)?;
        self.components
            .lock()
            .unwrap()
            .insert(path.to_string(), c.clone());
        Ok(c)
    }

    fn linker(
        &self,
        component: &Component,
        per_actor_tvm: tvm_wasmtime::PerActorTvmHost,
    ) -> wasmtime::Result<Linker<HostState>> {
        self.linker_opts(false, component, per_actor_tvm)
    }

    /// `wasi = true` additionally binds WASI 0.2 (the `ExecMode::TurnWasi`
    /// flavor). Gated per spawn: a plain turn-actor's linker never exposes
    /// `wasi:*`, so it cannot import ambient authority even if it tried.
    ///
    /// ADR-0029 Phase 6.9 D2 Session 14 (2026-09-01): `component` + `per_actor_tvm`
    /// added so the tvm-wasm substrate wires through the wasmos install path
    /// (Session 12's `install_tvm_imports_per_actor_budget`) instead of the
    /// deprecated `tvm_wasmtime::add_per_actor_to_linker`. Same per-actor
    /// budget-accounting semantics; portable across every wasmos-backed
    /// adapter.
    fn linker_opts(
        &self,
        wasi: bool,
        component: &Component,
        per_actor_tvm: tvm_wasmtime::PerActorTvmHost,
    ) -> wasmtime::Result<Linker<HostState>> {
        let mut linker = Linker::new(&self.engine);
        bind::girder::actor::host::add_to_linker::<_, wasmtime::component::HasSelf<HostState>>(
            &mut linker,
            |s: &mut HostState| s,
        )?;
        // T1 (spike S5): the tvm-wasm substrate on the SAME shared linker.
        // Harmless for turn/loop actors — a component only binds the imports
        // it declares; only tvm-flavored actors import `tvm:memory`.
        //
        // Session 14 wasmos install path: build a HostImports composite
        // with the three tvm:memory interfaces bound to this actor's
        // PerActorTvmHost, then install into the linker via the v48
        // async bridge. Same behavior as the retired
        // `add_per_actor_to_linker`, but routes through the wasmos
        // abstraction so this call site is portable across every
        // wasmos-backed adapter.
        let tvm_imports =
            tvm_wasmtime::wasmos_bindings::install_tvm_imports_per_actor_budget(
                wasmos_runtime_api::HostImports::new(),
                per_actor_tvm,
            );
        wasmos_runtime_wasmtime_v48::async_bridge::install_host_imports(
            &self.engine,
            &mut linker,
            component,
            &tvm_imports,
        )
        .map_err(|e| wasmtime::Error::msg(format!("wasmos tvm install: {e}")))?;
        if wasi {
            wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
        }
        Ok(linker)
    }
}

/// One instantiated turn-based component actor bound to its own `Store`
/// (§3.1 / §5.4). `Store` is `Send`, so the runtime can place it on any
/// worker (§3.1).
pub struct TurnActorInstance {
    store: Store<HostState>,
    bindings: bind::TurnActor,
}

impl TurnActorInstance {
    /// Instantiate + run `init` once (lifecycle INITIALIZING → READY, §5.5).
    // 8 args: every parameter is a flavor-distinguishing spawn input; a
    // builder for one boundary call site would be more ceremony than clarity.
    #[allow(clippy::too_many_arguments)]
    pub async fn spawn(
        engine: &GirderEngine,
        component: &Component,
        name: &ActorName,
        incarnation: IncarnationId,
        init_args: &[u8],
        limits: ActorLimits,
        routing: RoutingCtx,
        wasi: bool,
    ) -> wasmtime::Result<Self> {
        // Session 14: construct HostState first, extract the per-actor
        // tvm handle, then build the linker with the wasmos install path.
        // HostState carries a PerActorTvmHost internally; the clone is
        // cheap (two Arc bumps) and shares state with the store's copy.
        let hs = HostState::new(name, incarnation, limits).with_routing(routing);
        let per_actor_tvm = hs.tvm.clone();
        let linker = engine.linker_opts(wasi, component, per_actor_tvm)?;
        let mut store = Store::new(&engine.engine, hs);
        // §13.2: enforce the linear-memory budget (independent of preemption).
        store.limiter(|s| s as &mut dyn wasmtime::ResourceLimiter);
        // §7.4/§8.4 reduction model: the epoch callback yields to Tokio for
        // fairness up to the per-turn budget, then traps → DeadlineExceeded.
        // (Cooperative mode — the fairness counterfactual — skips epochs.)
        if engine.preempt {
            store.set_epoch_deadline(EPOCH_SLICE);
            store.epoch_deadline_callback(|mut ctx| {
                let hs = ctx.data_mut();
                // Forceful kill (Runtime::kill_actor): trap the in-flight turn.
                if hs
                    .routing
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(Ordering::SeqCst))
                {
                    return Err(wasmtime::Error::msg("girder: actor killed"));
                }
                hs.turn_slices += 1;
                if hs.turn_slices <= hs.max_turn_slices {
                    Ok(wasmtime::UpdateDeadline::Yield(EPOCH_SLICE))
                } else {
                    Err(wasmtime::Error::new(DeadlineExceededError("per-turn")))
                }
            });
        }
        let bindings = bind::TurnActor::instantiate_async(&mut store, component, &linker).await?;
        // wit/actor.wit rescope: `world turn-actor { export turn; }` — the
        // exports moved from world-level `init`/`handle` into `interface turn`,
        // so wasmtime bindgen surfaces them via the interface accessor rather
        // than as flat methods on the world struct. The rescope was driven by
        // wasm-cm's runtime-guest not wiring the extern-type imports that
        // world-level `use types.{...}` lowers into (see the comment on
        // `interface turn` in wit/actor.wit).
        bindings
            .girder_actor_turn()
            .call_init(&mut store, init_args)
            .await?
            .map_err(|e| wasmtime::Error::msg(format!("init failed: {e:?}")))?;
        Ok(Self { store, bindings })
    }

    /// One turn. `Ok` = instance still alive (a reply or a graceful
    /// guest `actor-error`); `Err` = a fatal trap/deadline/resource error —
    /// the instance is dead and the incarnation must terminate (S0 D8, §8.4).
    pub async fn handle(&mut self, msg: wit::Message) -> wasmtime::Result<TurnOutcome> {
        self.store.data_mut().turn_slices = 0; // fresh per-turn deadline budget
        match self
            .bindings
            .girder_actor_turn()
            .call_handle(&mut self.store, &msg)
            .await?
        {
            Ok(bytes) => Ok(TurnOutcome::Reply(bytes)),
            Err(ae) => Ok(TurnOutcome::ActorError(format!("{ae:?}"))),
        }
    }

    /// Whether the linear-memory budget was hit (for failure classification).
    pub fn mem_tripped(&self) -> bool {
        self.store.data().mem_tripped
    }
}

/// T1 phase 3 (spike S5): surface a guest `actor-error` as its **clean inner
/// message**, not the `{:?}` Debug of the enum. A tvm fault the guest mapped
/// (e.g. `tvm resource-exhausted: allocation-failed`) reaches the caller
/// readable and taxonomy-aligned (§8.4 vocabulary) instead of as
/// `Internal("...nested escaped Debug...")`. tvm-path-scoped: the turn/loop
/// paths are intentionally unchanged (their error strings are asserted by
/// the existing suite; widening this is a separate, out-of-scope change).
fn actor_error_msg(ae: wit::ActorError) -> String {
    match ae {
        wit::ActorError::Internal(s) => s,
        wit::ActorError::InvalidMessage(s) => format!("invalid-message: {s}"),
    }
}

/// S12 (spike S12 / D5): the supervisor's restart-vs-escalate decision, as
/// returned by a wasm **control-actor**. The host *executes* it; the
/// control-actor only chooses it (docs/S12-control-plane-as-wasm-actor.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlDecision {
    Restart,
    Escalate,
}

impl From<bind_control::girder::control::types::Decision> for ControlDecision {
    fn from(d: bind_control::girder::control::types::Decision) -> Self {
        match d {
            bind_control::girder::control::types::Decision::Restart => ControlDecision::Restart,
            bind_control::girder::control::types::Decision::Escalate => ControlDecision::Escalate,
        }
    }
}

/// S12 #2b: how a [`ControlActorInstance`] drives supervision mechanism when
/// the wasm control-actor calls `girder:host/ctl` (e.g. one-for-all: restart a
/// failed child's siblings). Implemented by the runtime (which owns the
/// registry); the trait lives here so `girder-wasmtime` stays independent of
/// `girder-runtime` (the crate dependency points this way). The methods are
/// non-blocking (they wrap `restart_actor` / `stop_actor`), so the host import
/// is a plain sync call — no fiber, no re-entrancy hazard.
pub trait ControlDriver: Send + Sync {
    fn restart(&self, name: &str);
    fn stop(&self, name: &str);
    /// Runtime-info (#2c): is `name` currently registered with a live
    /// incarnation? Read-only.
    fn is_up(&self, name: &str) -> bool;
    /// #2g: deliver a fire-and-forget message to `to` (dropped if absent/full).
    fn deliver(&self, to: &str, message_type: &str, payload: Vec<u8>);
    /// #2g: spawn a new actor named `name` from a registered `template`
    /// (no-op if the template is unknown).
    fn instantiate(&self, template: &str, name: &str);
}

/// S12 (spike S12 / D5, #2b): one instantiated **control-actor** — the
/// *cold*-path supervision policy running as a wasm component. The native
/// supervisor consults it once per child failure (rare, so the boundary cost is
/// cheap); the host keeps the *mechanism* — restart count, backoff,
/// re-instantiation. Since #2b the control-actor may also *drive* the host
/// (`girder:host/ctl`), routed to the runtime via the [`ControlDriver`]. See
/// docs/S12-control-plane-as-wasm-actor.md.
///
/// # Phase 6.5.e Session 1 (2026-09-02) — HOST-side wasmos migration
///
/// The `girder:host/ctl@0.1.0` interface the control-actor imports now
/// installs through [`control_ctl_wasmos::install_control_ctl_imports`]
/// (wasmos `#[host_iface(sync)]` + v48 `sync_bridge`) rather than the
/// wit-bindgen `bind_control::girder::host::ctl::add_to_linker` path.
/// Store data changes from `ControlHostState` (deleted) to `()`: the
/// handler captures the driver + timer slot directly, and the runtime
/// reads the requested timer through a shared `Arc<Mutex<Option<u32>>>`
/// held on the instance rather than through `store.data()`.
///
/// The GUEST-side exports (`init` / `on-child-exit` / `tick`) still
/// dispatch through `bind_control::Control::instantiate_async` +
/// `call_init` / `call_on_child_exit` / `call_tick` — a follow-up
/// session migrates the export side to
/// `wasmos_runtime_api::Runtime::instantiate` +
/// `Instance::call_export`.
pub struct ControlActorInstance {
    store: Store<()>,
    bindings: bind_control::Control,
    /// #2f timer slot — captured at `spawn` time, shared with the
    /// wasmos-native `ControlCtlHost` handler. The handler writes
    /// on `host.set-timer`; the runtime reads via
    /// [`Self::requested_timer`] after `spawn` returns.
    timer_slot: Arc<Mutex<Option<u32>>>,
}

impl ControlActorInstance {
    /// Instantiate + run `init` once (policy configuration; empty args = the
    /// policy's built-in defaults). `driver` backs the `girder:host/ctl`
    /// imports the control-actor may call.
    pub async fn spawn(
        engine: &GirderEngine,
        component: &Component,
        init_args: &[u8],
        driver: Arc<dyn ControlDriver>,
    ) -> wasmtime::Result<Self> {
        let mut linker: Linker<()> = Linker::new(&engine.engine);
        let timer_slot = Arc::new(Mutex::new(None));
        crate::control_ctl_wasmos::install_control_ctl_imports(
            &engine.engine,
            &mut linker,
            component,
            driver,
            Arc::clone(&timer_slot),
        )
        .map_err(|e| wasmtime::Error::msg(format!("install_control_ctl_imports: {e}")))?;
        let mut store = Store::new(&engine.engine, ());
        // The engine has epoch preemption on, so every store starts at
        // deadline 0 and would trap immediately. The control-actor is trusted,
        // tiny, cold-path policy code — we do *not* deadline-kill it; it simply
        // yields to Tokio on each epoch tick and runs to completion.
        if engine.preempt {
            store.set_epoch_deadline(EPOCH_SLICE);
            store.epoch_deadline_async_yield_and_update(EPOCH_SLICE);
        }
        let bindings =
            bind_control::Control::instantiate_async(&mut store, component, &linker).await?;
        // wit-control/control.wit rescope: exports moved from world-level
        // `init`/`on-child-exit`/`tick` into `interface control-lifecycle` —
        // see the parallel comment on the turn accessor above.
        bindings
            .girder_control_control_lifecycle()
            .call_init(&mut store, init_args)
            .await?
            .map_err(|e| wasmtime::Error::msg(format!("control init failed: {e}")))?;
        Ok(Self {
            store,
            bindings,
            timer_slot,
        })
    }

    /// Consult the policy about a failed child. `restarts` is the host's
    /// running restart count for this child (this failure included) — the host
    /// owns the bookkeeping, the wasm applies the rule (S12 D2).
    pub async fn on_child_exit(
        &mut self,
        name: &str,
        failure: &FailureClass,
        restarts: u32,
    ) -> wasmtime::Result<ControlDecision> {
        use bind_control::girder::control::types as ct;
        let failure = match failure {
            FailureClass::Trap(_) => ct::FailureClass::Trap,
            FailureClass::ResourceExhausted(_) => ct::FailureClass::ResourceExhausted,
            FailureClass::DeadlineExceeded => ct::FailureClass::DeadlineExceeded,
            FailureClass::SupervisorKilled => ct::FailureClass::SupervisorKilled,
        };
        let exit = ct::ChildExit {
            name: name.to_string(),
            failure,
            restarts,
        };
        let d = self
            .bindings
            .girder_control_control_lifecycle()
            .call_on_child_exit(&mut self.store, &exit)
            .await?;
        Ok(d.into())
    }

    /// #2f: the proactive-timer interval the control-actor requested via
    /// `host.set-timer` during `init` (`None` = no timer). The runtime reads
    /// this after instantiation to decide whether to drive [`tick`](Self::tick).
    ///
    /// Post-6.5.e Session 1: reads from the shared timer slot the
    /// wasmos-native `ControlCtlHost` handler writes to (moved off
    /// `store.data().requested_timer_ms` — the store data is now `()`).
    pub fn requested_timer(&self) -> Option<u32> {
        // Poisoned mutex would mean a `set-timer` handler panicked;
        // fall back to None rather than propagate — the runtime just
        // won't schedule a tick, which is the safe/no-op path.
        self.timer_slot
            .lock()
            .map(|slot| *slot)
            .unwrap_or(None)
    }

    /// #2f: drive one proactive sweep — the host calls this on the requested
    /// cadence. The control-actor may call `girder:host/ctl` (is-up / restart /
    /// stop) to do scheduled supervision, independent of any failure.
    pub async fn tick(&mut self) -> wasmtime::Result<()> {
        self.bindings
            .girder_control_control_lifecycle()
            .call_tick(&mut self.store)
            .await
    }
}

/// T1 (spike S5): one instantiated **tvm-flavored** turn actor. Identical
/// lifecycle/contract to [`TurnActorInstance`] (init → handle, host-correlated
/// reply, per-turn deadline) — the only difference is the `tvm-actor` world
/// (extra `tvm:memory` imports) and the injected shared substrate.
pub struct TvmTurnActorInstance {
    store: Store<HostState>,
    bindings: bind_tvm::TvmActor,
}

impl TvmTurnActorInstance {
    #[allow(clippy::too_many_arguments)]
    pub async fn spawn(
        engine: &GirderEngine,
        component: &Component,
        name: &ActorName,
        incarnation: IncarnationId,
        init_args: &[u8],
        limits: ActorLimits,
        routing: RoutingCtx,
        tvm: tvm_wasmtime::SharedTvmHost,
    ) -> wasmtime::Result<Self> {
        // Session 14: construct HostState first, extract per-actor tvm.
        let hs = HostState::new(name, incarnation, limits)
            .with_routing(routing)
            .with_tvm(tvm, limits.max_tvm_outstanding_bytes);
        let per_actor_tvm = hs.tvm.clone();
        let linker = engine.linker(component, per_actor_tvm)?;
        let mut store = Store::new(&engine.engine, hs);
        store.limiter(|s| s as &mut dyn wasmtime::ResourceLimiter);
        if engine.preempt {
            store.set_epoch_deadline(EPOCH_SLICE);
            store.epoch_deadline_callback(|mut ctx| {
                let hs = ctx.data_mut();
                // Forceful kill (Runtime::kill_actor): trap the in-flight turn.
                if hs
                    .routing
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(Ordering::SeqCst))
                {
                    return Err(wasmtime::Error::msg("girder: actor killed"));
                }
                hs.turn_slices += 1;
                if hs.turn_slices <= hs.max_turn_slices {
                    Ok(wasmtime::UpdateDeadline::Yield(EPOCH_SLICE))
                } else {
                    Err(wasmtime::Error::new(DeadlineExceededError("per-turn")))
                }
            });
        }
        let bindings =
            bind_tvm::TvmActor::instantiate_async(&mut store, component, &linker).await?;
        bindings
            .call_init(&mut store, init_args)
            .await?
            .map_err(|e| wasmtime::Error::msg(format!("init failed: {e:?}")))?;
        Ok(Self { store, bindings })
    }

    /// One turn (same semantics as [`TurnActorInstance::handle`]).
    pub async fn handle(&mut self, msg: wit::Message) -> wasmtime::Result<TurnOutcome> {
        self.store.data_mut().turn_slices = 0;
        // E1: budget-overrun reclassification. If the guest hit its tvm
        // budget during this turn the host import returned `AllocationFailed`
        // (the existing graceful path) — but per-actor enforcement says that
        // is fatal-and-restartable for THIS actor (a restart releases its
        // regions, so the failure is genuinely remediable, unlike substrate-
        // wide exhaustion). Post-turn we promote it to a fatal error the
        // supervisor classifies as `ResourceExhausted`.
        let outcome = self.bindings.call_handle(&mut self.store, &msg).await;
        if self.store.data().tvm.budget_overrun() {
            self.store.data().tvm.reset_overrun();
            return Err(wasmtime::Error::new(DeadlineExceededError("tvm budget")));
        }
        match outcome? {
            Ok(bytes) => Ok(TurnOutcome::Reply(bytes)),
            Err(ae) => Ok(TurnOutcome::ActorError(actor_error_msg(ae))),
        }
    }

    pub fn mem_tripped(&self) -> bool {
        self.store.data().mem_tripped
    }

    /// E1: true if the per-actor tvm budget was breached this turn. The
    /// supervisor uses this to classify the trap as `ResourceExhausted`
    /// rather than a generic `DeadlineExceeded`.
    pub fn tvm_budget_overrun(&self) -> bool {
        self.store.data().tvm.budget_overrun()
    }
}

/// B1: one instantiated **loop** actor (§5.4). Exports `run`, which drives
/// its own `recv`/`reply` (the host suspends the fiber on `recv`). Unlike a
/// turn actor, the epoch callback yields for fairness on every slice — a
/// loop actor *legitimately* runs for its whole life, so the per-turn
/// deadline doesn't apply.
///
/// D2 — a tight-loop hang with no `recv`/await is *not* the same case. The
/// callback now also enforces a **liveness budget**: `turn_slices` counts
/// the slices since the last visit through `recv`/`reply` (the canonical
/// loop-actor progress signal). If too many slices elapse without progress
/// the loop is trapped → `DeadlineExceeded`, supervised like any other
/// fatal failure. A real loop with periodic `recv` keeps the counter at 0;
/// a wedged tight loop without `recv` is killed in bounded time.
pub struct LoopActorInstance {
    store: Store<HostState>,
    bindings: bind_loop::LoopActor,
}

impl LoopActorInstance {
    #[allow(clippy::too_many_arguments)]
    pub async fn spawn(
        engine: &GirderEngine,
        component: &Component,
        name: &ActorName,
        incarnation: IncarnationId,
        init_args: &[u8],
        limits: ActorLimits,
        routing: RoutingCtx,
        loop_rx: tokio::sync::mpsc::Receiver<LoopMsg>,
    ) -> wasmtime::Result<Self> {
        // Session 14: construct HostState first, extract per-actor tvm.
        let hs = HostState::new(name, incarnation, limits)
            .with_routing(routing)
            .with_loop_inbox(loop_rx);
        let per_actor_tvm = hs.tvm.clone();
        let linker = engine.linker(component, per_actor_tvm)?;
        let mut store = Store::new(&engine.engine, hs);
        store.limiter(|s| s as &mut dyn wasmtime::ResourceLimiter);
        if engine.preempt {
            // Fairness + liveness (D2): yield every slice, count slices since
            // the last `recv`/`reply` for the wedged-tight-loop kill, and
            // honour `Runtime::kill_actor` like the turn callback does.
            store.set_epoch_deadline(EPOCH_SLICE);
            store.epoch_deadline_callback(|mut ctx| {
                let hs = ctx.data_mut();
                // Forceful kill (Runtime::kill_actor): trap the in-flight run.
                if hs
                    .routing
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(Ordering::SeqCst))
                {
                    return Err(wasmtime::Error::msg("girder: actor killed"));
                }
                hs.turn_slices += 1;
                if hs.turn_slices > hs.max_turn_slices {
                    return Err(wasmtime::Error::new(DeadlineExceededError(
                        "loop-actor liveness",
                    )));
                }
                Ok(wasmtime::UpdateDeadline::Yield(EPOCH_SLICE))
            });
        }
        let bindings =
            bind_loop::LoopActor::instantiate_async(&mut store, component, &linker).await?;
        // wit/actor.wit rescope: exports moved from world-level `init`/`run`
        // into `interface loop-lifecycle` — see the parallel comment on the
        // turn accessor above.
        bindings
            .girder_actor_loop_lifecycle()
            .call_init(&mut store, init_args)
            .await?
            .map_err(|e| wasmtime::Error::msg(format!("init failed: {e:?}")))?;
        // D2: init may have done substantial wasm work (e.g. control-actor
        // registering a timer + template state); that's not loop activity
        // and must not pre-bias the liveness budget against `run`'s first
        // `recv`. Reset before handing back to the caller.
        store.data_mut().turn_slices = 0;
        Ok(Self { store, bindings })
    }

    /// Run the guest's `run()` to completion. `Ok` = graceful (returned, or
    /// returned an `actor-error` — logged); `Err` = a fatal trap, classify
    /// with [`classify_failure`].
    pub async fn run(&mut self) -> wasmtime::Result<()> {
        // D2: fresh liveness budget at the start of run (a defence-in-depth
        // reset on top of the per-`recv`/`reply` resets — a restarted loop
        // actor enters run with a clean counter).
        self.store.data_mut().turn_slices = 0;
        match self
            .bindings
            .girder_actor_loop_lifecycle()
            .call_run(&mut self.store)
            .await?
        {
            Ok(()) => Ok(()),
            Err(ae) => {
                tracing::warn!("loop actor run() returned actor-error: {ae:?}");
                Ok(())
            }
        }
    }

    pub fn mem_tripped(&self) -> bool {
        self.store.data().mem_tripped
    }
}

/// Outcome of one *non-fatal* turn. A fatal trap/deadline/resource error is
/// the `Err` of [`TurnActorInstance::handle`]; classify it with
/// [`classify_failure`].
#[derive(Debug)]
pub enum TurnOutcome {
    Reply(Vec<u8>),
    ActorError(String),
}

/// Sentinel error returned by an epoch callback when the per-turn or
/// per-loop-liveness deadline is exceeded. `classify_failure` downcasts on
/// this so the §8.4 taxonomy reports `DeadlineExceeded` rather than a plain
/// `Trap` — the callback's `wasmtime::Error::msg("…")` form does NOT
/// surface as `Trap::Interrupt`, so without a typed marker every deadline
/// trap would misclassify (D2 surfaced this; the turn/tvm/sir callbacks
/// have the same shape and now use the same marker).
#[derive(Debug)]
pub(crate) struct DeadlineExceededError(pub &'static str);

impl std::fmt::Display for DeadlineExceededError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "girder: {} deadline exceeded", self.0)
    }
}

impl std::error::Error for DeadlineExceededError {}

/// Map a fatal `handle` error onto the §8.4 failure taxonomy.
pub fn classify_failure(err: &wasmtime::Error, mem_tripped: bool) -> girder_core::FailureClass {
    use girder_core::FailureClass;
    if mem_tripped {
        return FailureClass::ResourceExhausted("linear memory budget".into());
    }
    // A girder epoch-callback deadline error — see `DeadlineExceededError`.
    // Checked before the `wasmtime::Trap` arm because the marker rides inside
    // a `wasmtime::Error`, not a `wasmtime::Trap` variant.
    if let Some(d) = err.downcast_ref::<DeadlineExceededError>() {
        // E1: the tvm-budget overrun reuses the marker but classifies as
        // `ResourceExhausted` rather than `DeadlineExceeded` — it's a
        // *memory* budget, not a time budget.
        if d.0 == "tvm budget" {
            return FailureClass::ResourceExhausted("tvm outstanding-bytes budget".into());
        }
        return FailureClass::DeadlineExceeded;
    }
    if let Some(trap) = err.downcast_ref::<wasmtime::Trap>() {
        if matches!(trap, wasmtime::Trap::Interrupt) {
            return FailureClass::DeadlineExceeded;
        }
        return FailureClass::Trap(format!("{trap}"));
    }
    FailureClass::Trap(format!("{err:#}"))
}

/// Re-export the generated WIT message type so the runtime can build it.
pub use bind::girder::actor::types::{
    ActorRef as WitActorRef, IncarnationId as WitIncarnationId, Lane as WitLane,
    Message as WitMessage,
};

/// Convert a core message into the generated WIT message by **moving** its
/// fields (no per-turn deep copy — the actor loop owns the message and hands
/// it over). Keeps bindgen-type construction inside this crate.
pub fn wit_message(core: girder_core::Message) -> WitMessage {
    let girder_core::Message {
        source,
        destination,
        correlation,
        message_type,
        payload,
        metadata,
        timestamp_nanos,
        lane,
    } = core;
    WitMessage {
        source: WitActorRef {
            name: source.name.0,
            incarnation: WitIncarnationId {
                hi: (source.incarnation.0 >> 64) as u64,
                lo: source.incarnation.0 as u64,
            },
        },
        destination: destination.0,
        correlation: correlation.map(|c| c.0),
        message_type,
        payload,
        metadata,
        timestamp: timestamp_nanos,
        lane: match lane {
            girder_core::Lane::Request => WitLane::Request,
            girder_core::Lane::Reply => WitLane::Reply,
        },
    }
}

// ---------------------------------------------------------------------------
// M3 — Shared Immutable Regions (DESIGN.md §13.3; spike S1 resolved).
//
// The actor-model split the design flagged: a core-module flavor, parallel to
// the component path above, sharing the engine/epoch/limiter machinery.
// ---------------------------------------------------------------------------

impl GirderEngine {
    /// Compile-once core module (the SIR path). `.wat` is accepted (the `wat`
    /// feature is on); `Module` is `Send + Sync` and cheap to clone.
    pub fn load_module(&self, path: &str) -> wasmtime::Result<Module> {
        if let Some(m) = self.modules.lock().unwrap().get(path) {
            return Ok(m.clone());
        }
        let m = Module::from_file(&self.engine, path)?;
        self.modules
            .lock()
            .unwrap()
            .insert(path.to_string(), m.clone());
        Ok(m)
    }

    /// Create a Shared Immutable Region (§13.3 lifecycle: allocate → fill →
    /// seal). The dataset is copied **once**, host-side, before any consumer
    /// instance exists; thereafter SIR actors read it in place (zero per-actor
    /// copy). `SharedMemory` is internally Arc-backed — clones share the bytes.
    pub fn create_region(&self, data: &[u8]) -> wasmtime::Result<SharedRegion> {
        const PAGE: usize = 64 * 1024;
        let pages = data.len().div_ceil(PAGE).max(1) as u32;
        let ty = wasmtime::MemoryType::shared(pages, 65536);
        let mem = SharedMemory::new(&self.engine, ty)?;
        // SAFETY: single host-side producer; no consumer instance exists yet,
        // so there is no concurrent access during the fill. This is the only
        // unsafe in the crate and is confined to the seal step (§13.3).
        #[allow(unsafe_code)]
        unsafe {
            let dst = mem.data().as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        }
        Ok(SharedRegion {
            mem,
            len: data.len(),
        })
    }
}

/// A sealed, host-owned shared **immutable** region (§13.3). Cloning shares
/// the same bytes (Arc-backed). Immutability is a trust-boundary convention —
/// the engine cannot mark linear memory read-only (§13.3 limitation 1) — but a
/// rogue write is *confined*: Wasm memory isolation keeps it within this
/// region; it can never reach host memory or another actor's private memory.
#[derive(Clone)]
pub struct SharedRegion {
    mem: SharedMemory,
    len: usize,
}

impl SharedRegion {
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// One core-module SIR actor bound to its own `Store`, importing the shared
/// region as its only linear memory (S1 ABI: `handle(i64,i64)->i64`).
pub struct SirActorInstance {
    store: Store<HostState>,
    handle: wasmtime::TypedFunc<(i64, i64), i64>,
}

impl SirActorInstance {
    pub async fn spawn(
        engine: &GirderEngine,
        module: &Module,
        region: &SharedRegion,
        name: &ActorName,
        incarnation: IncarnationId,
        limits: ActorLimits,
    ) -> wasmtime::Result<Self> {
        let mut store = Store::new(&engine.engine, HostState::new(name, incarnation, limits));
        store.limiter(|s| s as &mut dyn wasmtime::ResourceLimiter);
        if engine.preempt {
            store.set_epoch_deadline(EPOCH_SLICE);
            store.epoch_deadline_callback(|mut ctx| {
                let hs = ctx.data_mut();
                // Forceful kill (Runtime::kill_actor): trap the in-flight turn.
                if hs
                    .routing
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(Ordering::SeqCst))
                {
                    return Err(wasmtime::Error::msg("girder: actor killed"));
                }
                hs.turn_slices += 1;
                if hs.turn_slices <= hs.max_turn_slices {
                    Ok(wasmtime::UpdateDeadline::Yield(EPOCH_SLICE))
                } else {
                    Err(wasmtime::Error::new(DeadlineExceededError("per-turn")))
                }
            });
        }
        let mut linker = wasmtime::Linker::new(&engine.engine);
        linker.define(&store, "girder:sir", "region", region.mem.clone())?;
        let instance = linker.instantiate_async(&mut store, module).await?;
        let handle = instance.get_typed_func::<(i64, i64), i64>(&mut store, "handle")?;
        Ok(Self { store, handle })
    }

    /// One turn (S1 ABI): reduce `count` u64s at byte `offset` of the shared
    /// region, in place — no per-actor copy of the dataset.
    pub async fn handle(&mut self, offset: u64, count: u64) -> wasmtime::Result<u64> {
        self.store.data_mut().turn_slices = 0;
        let r = self
            .handle
            .call_async(&mut self.store, (offset as i64, count as i64))
            .await?;
        Ok(r as u64)
    }

    /// Whether the per-store `ResourceLimiter` denied a memory growth this
    /// turn (§13.2). The SIR ABI's *primary* memory is the host-provided,
    /// fixed-size shared region — it cannot grow — but a SIR module may also
    /// declare a *private* growable memory (multi-memory is enabled) and any
    /// growth past `Budgets::max_linear_memory_bytes` trips this flag. The
    /// supervisor uses it to classify the subsequent trap as
    /// `ResourceExhausted` rather than a plain `Trap` (§8.4 / B2 refinement).
    pub fn mem_tripped(&self) -> bool {
        self.store.data().mem_tripped
    }
}

// ---------------------------------------------------------------------------
// S6-B — tvm-wasm raw-imports fast path (spike S6 D2).
//
// A trusted CORE-MODULE actor flavor, parallel to the SIR path above and to
// the component `tvm-actor` world (T1 ph.1–4). The raw imports skip the
// component-model canonical ABI entirely: one host scratch copy, i32 error
// codes. The `RawTvmActorInstance` variant here uses a **per-actor** TvmHost
// (in the store data as `RawTvmState { tvm: TvmHost, ... }` implementing
// `AsMut<TvmHost>`), installed via the wasmos
// `add_raw_imports_per_actor_projected::<RawTvmState>` entry point + v48
// core_import_bridge (ADR-0029 Phase 6.9.d Session 6). The cross-actor-
// shared variant lives on `SharedRawTvmActorInstance` further below and
// uses `raw_linker_wasmos::add_raw_shared(SharedTvmHost)` — the two
// concurrency models coexist in the wasmos raw path via a single enum
// `TvmHostSource { Shared(SharedTvmHost), PerActor(TvmHostExtractor) }`.
// The region is created host-side (raw imports expose no `create`),
// mirroring SIR's host-owned region.
// ---------------------------------------------------------------------------

/// Per-actor store data for the raw-tvm path: an owned `TvmHost` plus the
/// epoch/limiter subset `SirActorInstance` uses.
pub struct RawTvmState {
    tvm: TvmHost,
    turn_slices: u64,
    max_turn_slices: u64,
    max_memory_bytes: usize,
    mem_tripped: bool,
}

impl RawTvmState {
    fn new(limits: ActorLimits) -> Self {
        Self {
            tvm: TvmHost::new(),
            turn_slices: 0,
            max_turn_slices: limits.max_turn_slices,
            max_memory_bytes: limits.max_memory_bytes,
            mem_tripped: false,
        }
    }
}

/// Lets `tvm_wasmtime::add_raw_imports::<RawTvmState>` project to the host.
impl AsMut<TvmHost> for RawTvmState {
    fn as_mut(&mut self) -> &mut TvmHost {
        &mut self.tvm
    }
}

impl wasmtime::ResourceLimiter for RawTvmState {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.max_memory_bytes {
            self.mem_tripped = true;
            Ok(false)
        } else {
            Ok(true)
        }
    }
    fn table_growing(
        &mut self,
        _current: usize,
        _desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(true)
    }
}

/// One core-module raw-tvm actor bound to its own `Store`, with a host-owned
/// per-actor region. ABI (SIR-style scalar): `handle(region_id, n) -> i64`.
pub struct RawTvmActorInstance {
    store: Store<RawTvmState>,
    handle: wasmtime::TypedFunc<(i64, i64), i64>,
    region_id: u16,
}

impl RawTvmActorInstance {
    pub async fn spawn(
        engine: &GirderEngine,
        module: &Module,
        _name: &ActorName,
        _incarnation: IncarnationId,
        limits: ActorLimits,
        region_capacity: u32,
    ) -> wasmtime::Result<Self> {
        let mut store = Store::new(&engine.engine, RawTvmState::new(limits));
        store.limiter(|s| s as &mut dyn wasmtime::ResourceLimiter);
        if engine.preempt {
            store.set_epoch_deadline(EPOCH_SLICE);
            store.epoch_deadline_callback(|mut ctx| {
                let st = ctx.data_mut();
                st.turn_slices += 1;
                if st.turn_slices <= st.max_turn_slices {
                    Ok(wasmtime::UpdateDeadline::Yield(EPOCH_SLICE))
                } else {
                    Err(wasmtime::Error::new(DeadlineExceededError("per-turn")))
                }
            });
        }
        // Host pre-creates the region (raw imports expose no `create`).
        let region_id = {
            use tvm_wasmtime::prelude::RegionKind;
            store
                .data_mut()
                .tvm
                .create_region(RegionKind::HotHeap, region_capacity)
                .map_err(|e| wasmtime::Error::msg(format!("tvm create-region: {e:?}")))?
        };
        let mut linker = wasmtime::Linker::new(&engine.engine);
        // ADR-0029 Phase 6.9.d Session 6 — per-actor wasmos install
        // path. The Session 5 tvm-wasm follow-up added
        // `add_raw_imports_per_actor_projected::<T>` for stores
        // whose data holds `TvmHost` through `AsMut<TvmHost>` —
        // exactly `RawTvmState`'s shape. The v48 bridge populates
        // `ctx.consumer_state` with `caller.data_mut()` per call;
        // the extractor projects that through `RawTvmState::as_mut`
        // to reach the per-actor `TvmHost`. Semantically identical
        // to the retired `tvm_wasmtime::add_raw_imports` line —
        // just routed through the wasmos abstraction so this call
        // site is portable across every wasmos-backed runtime.
        let wasmos_imports = tvm_wasmtime::raw_linker_wasmos::add_raw_imports_per_actor_projected::<
            RawTvmState,
        >(wasmos_runtime_api::CoreImports::new());
        wasmos_runtime_wasmtime_v48::core_import_bridge::install_core_imports(
            &mut linker,
            module,
            &wasmos_imports,
        )
        .map_err(|e| wasmtime::Error::msg(format!("wasmos install_core_imports: {e}")))?;
        let instance = linker.instantiate_async(&mut store, module).await?;
        let handle = instance.get_typed_func::<(i64, i64), i64>(&mut store, "handle")?;
        Ok(Self {
            store,
            handle,
            region_id,
        })
    }

    /// One turn: the guest round-trips `n` bytes through its region via the
    /// raw imports and returns a checksum (>=0), or a negative error
    /// sentinel (-1 alloc, -2 write, -3 read).
    pub async fn handle(&mut self, n: u64) -> wasmtime::Result<i64> {
        self.store.data_mut().turn_slices = 0;
        let rid = self.region_id as i64;
        let r = self
            .handle
            .call_async(&mut self.store, (rid, n as i64))
            .await?;
        Ok(r)
    }

    pub fn mem_tripped(&self) -> bool {
        self.store.data().mem_tripped
    }
}

// ---------------------------------------------------------------------------
// S6-B cross-actor — raw fast path on the *shared* substrate (upstream
// `add_raw_shared`, tvm-wasm b75e5dd). Unlike `RawTvmActorInstance` (per-actor
// `TvmHost`), this projects to the runtime's one `SharedTvmHost`, so a region
// written by one raw actor is visible to another — the raw analogue of the
// component path's `add_shared_to_linker`. `add_raw_shared` provides the
// minimal correct subset (alloc/write/read; uncached + lock-per-call).
// ---------------------------------------------------------------------------

/// Host-side: create a region in the shared substrate (raw imports expose
/// no `create`). Keeps the tvm-wasm `ManagerHost`/`RegionKind` dependency
/// inside this crate (girder-runtime depends on girder-wasmtime only).
pub fn create_shared_region(shared: &SharedTvmHost, capacity: u32) -> wasmtime::Result<u16> {
    use tvm_wasmtime::prelude::RegionKind;
    let mut g = shared.lock();
    g.create_region(RegionKind::HotHeap, capacity)
        .map_err(|e| wasmtime::Error::msg(format!("tvm create-region: {e:?}")))
}

/// Per-actor store data for the *shared* raw path: a clone of the runtime's
/// `SharedTvmHost` (so regions are visible across raw actors) + the
/// epoch/limiter subset.
pub struct SharedRawTvmState {
    tvm: SharedTvmHost,
    turn_slices: u64,
    max_turn_slices: u64,
    max_memory_bytes: usize,
    mem_tripped: bool,
}

impl SharedRawTvmState {
    fn new(limits: ActorLimits, tvm: SharedTvmHost) -> Self {
        Self {
            tvm,
            turn_slices: 0,
            max_turn_slices: limits.max_turn_slices,
            max_memory_bytes: limits.max_memory_bytes,
            mem_tripped: false,
        }
    }
}

/// Lets `tvm_wasmtime::add_raw_shared::<SharedRawTvmState>` project to the
/// shared host.
impl AsMut<SharedTvmHost> for SharedRawTvmState {
    fn as_mut(&mut self) -> &mut SharedTvmHost {
        &mut self.tvm
    }
}

impl wasmtime::ResourceLimiter for SharedRawTvmState {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.max_memory_bytes {
            self.mem_tripped = true;
            Ok(false)
        } else {
            Ok(true)
        }
    }
    fn table_growing(
        &mut self,
        _current: usize,
        _desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(true)
    }
}

/// One raw-tvm actor on the shared substrate. Two exports: `wr(region, n)`
/// fills+allocs+writes and returns the packed handle; `rd(handle, n)` reads
/// it back and returns a checksum. Negative returns are error sentinels.
pub struct SharedRawTvmActorInstance {
    store: Store<SharedRawTvmState>,
    wr: wasmtime::TypedFunc<(i64, i64), i64>,
    rd: wasmtime::TypedFunc<(i64, i64), i64>,
}

impl SharedRawTvmActorInstance {
    pub async fn spawn(
        engine: &GirderEngine,
        module: &Module,
        _name: &ActorName,
        _incarnation: IncarnationId,
        limits: ActorLimits,
        tvm: SharedTvmHost,
    ) -> wasmtime::Result<Self> {
        let mut store = Store::new(&engine.engine, SharedRawTvmState::new(limits, tvm));
        store.limiter(|s| s as &mut dyn wasmtime::ResourceLimiter);
        if engine.preempt {
            store.set_epoch_deadline(EPOCH_SLICE);
            store.epoch_deadline_callback(|mut ctx| {
                let st = ctx.data_mut();
                st.turn_slices += 1;
                if st.turn_slices <= st.max_turn_slices {
                    Ok(wasmtime::UpdateDeadline::Yield(EPOCH_SLICE))
                } else {
                    Err(wasmtime::Error::new(DeadlineExceededError("per-turn")))
                }
            });
        }
        let mut linker = wasmtime::Linker::new(&engine.engine);
        // ADR-0029 Phase 6.9.d Session 3 — wasmos install path.
        // The shared-substrate raw actor is architecturally aligned
        // with the wasmos raw_linker_wasmos (both close a
        // SharedTvmHost into the handler struct — no per-call Store
        // projection needed). Migrate this specific call site through
        // the wasmos CoreImports composite + v48 core_import_bridge.
        //
        // The tvm.clone() here shares the same Arc<Mutex<Inner>> as
        // the store's SharedTvmHost (see SharedRawTvmState::new
        // above), so a region written by the guest via one path is
        // observed by the other — exactly the shared-substrate
        // invariant this actor variant guarantees.
        let wasmos_imports = tvm_wasmtime::raw_linker_wasmos::add_raw_shared(
            wasmos_runtime_api::CoreImports::new(),
            store.data().tvm.clone(),
        );
        wasmos_runtime_wasmtime_v48::core_import_bridge::install_core_imports(
            &mut linker,
            module,
            &wasmos_imports,
        )
        .map_err(|e| wasmtime::Error::msg(format!("wasmos install_core_imports: {e}")))?;
        let instance = linker.instantiate_async(&mut store, module).await?;
        let wr = instance.get_typed_func::<(i64, i64), i64>(&mut store, "wr")?;
        let rd = instance.get_typed_func::<(i64, i64), i64>(&mut store, "rd")?;
        Ok(Self { store, wr, rd })
    }

    /// Fill + alloc + write `n` bytes into shared region `region_id`;
    /// returns the packed handle (or a negative sentinel).
    pub async fn write(&mut self, region_id: u16, n: u64) -> wasmtime::Result<i64> {
        self.store.data_mut().turn_slices = 0;
        let r = self
            .wr
            .call_async(&mut self.store, (region_id as i64, n as i64))
            .await?;
        Ok(r)
    }

    /// Read the packed handle's `n` bytes back; returns their checksum (or a
    /// negative sentinel). Visible cross-actor via the shared substrate.
    pub async fn read(&mut self, packed: i64, n: u64) -> wasmtime::Result<i64> {
        self.store.data_mut().turn_slices = 0;
        let r = self
            .rd
            .call_async(&mut self.store, (packed, n as i64))
            .await?;
        Ok(r)
    }

    pub fn mem_tripped(&self) -> bool {
        self.store.data().mem_tripped
    }
}

// ---------------------------------------------------------------------------
// S6-C — tvm-wasm imported-memory TRUE zero-copy actor flavor (spike S6 D2;
// engine-config experiment resolved → unified engine viable). A trusted
// core-module actor whose ONLY memory is a tvm `ImportedRegion` (a bounded
// `wasmtime::Memory`) the host fills; the guest reads it IN PLACE — no host
// call, no canonical ABI. Like SIR, but the region is tvm-managed (alloc/
// generation/pin/policy). Per-actor by nature (a `Memory` is store-bound;
// cross-actor sharing is SIR's `SharedMemory`). Runs on the plain
// `GirderEngine` — zero-copy correctness needs no config change; the
// `memory_may_move(false)` *perf* tuning is separately de-risked by the
// experiment above and applied as a follow-up, not bundled here.
// ---------------------------------------------------------------------------

/// One core-module actor reading a host-filled tvm imported region in place.
/// ABI (SIR S1): `handle(offset_bytes, count_u64) -> i64` XOR-reduce.
pub struct ImportedTvmActorInstance {
    store: Store<HostState>,
    handle: wasmtime::TypedFunc<(i64, i64), i64>,
    /// Keeps the region (and its `Memory`/metadata) alive for the instance.
    _region: tvm_wasmtime::prelude::ImportedRegion,
    base_off: i64,
}

impl ImportedTvmActorInstance {
    pub async fn spawn(
        engine: &GirderEngine,
        module: &Module,
        name: &ActorName,
        incarnation: IncarnationId,
        limits: ActorLimits,
        dataset: &[u8],
    ) -> wasmtime::Result<Self> {
        use tvm_wasmtime::prelude::{AllocatorKind, ImportedRegion, PlacementPolicy, RegionKind};
        use wasmtime::AsContextMut;

        let mut store = Store::new(&engine.engine, HostState::new(name, incarnation, limits));
        store.limiter(|s| s as &mut dyn wasmtime::ResourceLimiter);
        if engine.preempt {
            store.set_epoch_deadline(EPOCH_SLICE);
            store.epoch_deadline_callback(|mut ctx| {
                let hs = ctx.data_mut();
                // Forceful kill (Runtime::kill_actor): trap the in-flight turn.
                if hs
                    .routing
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(Ordering::SeqCst))
                {
                    return Err(wasmtime::Error::msg("girder: actor killed"));
                }
                hs.turn_slices += 1;
                if hs.turn_slices <= hs.max_turn_slices {
                    Ok(wasmtime::UpdateDeadline::Yield(EPOCH_SLICE))
                } else {
                    Err(wasmtime::Error::new(DeadlineExceededError("per-turn")))
                }
            });
        }
        // Create the tvm region (its `Memory`) in this store, then host-fill
        // it. The guest will read these bytes directly (zero-copy).
        let capacity = dataset.len().max(1) as u32;
        let mut region = {
            let mut cx = store.as_context_mut();
            ImportedRegion::new(
                &mut cx,
                0,
                RegionKind::HotHeap,
                capacity,
                AllocatorKind::Bump,
                PlacementPolicy::for_kind(RegionKind::HotHeap),
            )
            .map_err(|e| wasmtime::Error::msg(format!("tvm imported-region: {e:?}")))?
        };
        let h = region
            .alloc(dataset.len() as u32)
            .map_err(|e| wasmtime::Error::msg(format!("tvm alloc: {e:?}")))?;
        region
            .write(&mut store, h, dataset)
            .map_err(|e| wasmtime::Error::msg(format!("tvm host-fill write: {e:?}")))?;

        let mut linker = wasmtime::Linker::new(&engine.engine);
        let iname = region.import_name();
        linker.define(&store, "tvm", &iname, region.memory())?;
        let instance = linker.instantiate_async(&mut store, module).await?;
        let handle = instance.get_typed_func::<(i64, i64), i64>(&mut store, "handle")?;
        Ok(Self {
            store,
            handle,
            _region: region,
            base_off: h.offset as i64,
        })
    }

    /// One turn (SIR S1 ABI): XOR-reduce `count` u64s at `offset` bytes into
    /// the host-filled region, read in place (zero-copy) — no per-actor copy.
    pub async fn handle(&mut self, offset: u64, count: u64) -> wasmtime::Result<u64> {
        self.store.data_mut().turn_slices = 0;
        let off = self.base_off + offset as i64;
        let r = self
            .handle
            .call_async(&mut self.store, (off, count as i64))
            .await?;
        Ok(r as u64)
    }

    pub fn mem_tripped(&self) -> bool {
        self.store.data().mem_tripped
    }
}

// ---------------------------------------------------------------------------
// S6-C engine-config build experiment (spike S6 D2; "uncertain outcome is
// what makes it an experiment"). Question: can ONE wasmtime Config satisfy
// both Girder's needs (epoch interruption §7.4, threads/shared-mem for SIR,
// on-demand + pooling) AND tvm-wasm imported-region needs (memory_may_move
// (false), multi-memory, custom-page-sizes) — so imported-memory TRUE
// zero-copy works while SIR and §7.4 preemption survive — or is a SEPARATE
// engine required for S6-C actors? This module *runs* it and records the
// empirical truth (see docs/S6-tvm-fast-path.md for the conclusion).
// ---------------------------------------------------------------------------
#[cfg(test)]
mod s6c_engine_config_experiment {
    use wasmtime::{Config, Engine, Linker, Memory, MemoryType, Module, SharedMemory, Store, Trap};

    /// Girder's `build_with` config + the tvm imported-region additions.
    fn merged_config(pooled: bool) -> Config {
        let mut c = Config::new();
        // Girder (build_with):
        c.epoch_interruption(true);
        c.memory_init_cow(true);
        c.wasm_threads(true);
        c.shared_memory(true);
        // tvm-wasm imported_region_engine_config():
        c.wasm_multi_memory(true);
        c.memory_may_move(false);
        c.wasm_custom_page_sizes(true);
        if pooled {
            let mut p = wasmtime::PoolingAllocationConfig::new();
            p.total_core_instances(64);
            p.total_memories(128);
            p.total_tables(64);
            p.total_stacks(64);
            p.max_memory_size(8 << 20);
            c.allocation_strategy(wasmtime::InstanceAllocationStrategy::Pooling(p));
        }
        c
    }

    // P1: does the merged Config even build an Engine? (on-demand + pooled)
    #[test]
    fn p1_merged_config_builds() {
        Engine::new(&merged_config(false)).expect("on-demand merged engine");
        Engine::new(&merged_config(true)).expect("pooled merged engine");
    }

    // P2: SIR coexistence — under memory_may_move(false), can we still make a
    // GROWABLE shared memory (SIR: MemoryType::shared(1, 65536), max≫min) AND
    // a bounded imported memory (ImportedRegion: max==min) in the same store?
    #[test]
    fn p2_sir_growable_shared_and_bounded_coexist() {
        let engine = Engine::new(&merged_config(false)).unwrap();
        // SIR makes its shared region via `SharedMemory::new` (exactly as
        // `GirderEngine::create_region` does), not `Memory::new`.
        let sir = SharedMemory::new(&engine, MemoryType::shared(1, 65536));
        assert!(
            sir.is_ok(),
            "SIR-style growable shared memory must still build under \
             memory_may_move(false): {sir:?}"
        );
        let mut store = Store::new(&engine, ());
        let bounded = Memory::new(&mut store, MemoryType::new(4, Some(4)));
        assert!(
            bounded.is_ok(),
            "ImportedRegion-style bounded memory must build: {bounded:?}"
        );
    }

    // P3: imported-memory TRUE zero-copy — guest writes the imported memory
    // directly; host reads the SAME Memory's bytes with NO copy call.
    #[test]
    fn p3_imported_memory_is_zero_copy() {
        let engine = Engine::new(&merged_config(false)).unwrap();
        let mut store = Store::new(&engine, ());
        // epoch_interruption(true) ⇒ default deadline is 0 (instant trap);
        // Girder sets a per-store deadline in spawn. Set it far out here so
        // the trivial `poke` is not preempted (P4 covers preemption).
        store.set_epoch_deadline(u64::MAX);
        let mem = Memory::new(&mut store, MemoryType::new(1, Some(1))).unwrap();
        let module = Module::new(
            &engine,
            r#"(module
                 (import "tvm" "region" (memory 1))
                 (func (export "poke") (param i32 i32)
                   (i32.store8 (local.get 0) (local.get 1))))"#,
        )
        .unwrap();
        let mut linker = Linker::new(&engine);
        linker.define(&store, "tvm", "region", mem).unwrap();
        let inst = linker.instantiate(&mut store, &module).unwrap();
        let poke = inst
            .get_typed_func::<(i32, i32), ()>(&mut store, "poke")
            .unwrap();
        poke.call(&mut store, (7, 0x5A)).unwrap();
        // Host reads the imported Memory directly — no read()/copy call.
        assert_eq!(
            mem.data(&store)[7],
            0x5A,
            "host must see the guest's write in-place (zero-copy)"
        );
    }

    // P4: §7.4 preemption must SURVIVE memory_may_move(false). An infinite
    // guest loop under an epoch deadline must still trap Interrupt.
    #[test]
    fn p4_epoch_preemption_still_fires() {
        let engine = Engine::new(&merged_config(false)).unwrap();
        let module = Module::new(
            &engine,
            r#"(module (func (export "spin") (loop $l (br $l))))"#,
        )
        .unwrap();
        let mut store = Store::new(&engine, ());
        store.set_epoch_deadline(1);
        // Background advance (mirrors Girder's Ticker).
        let e2 = engine.clone();
        let h = std::thread::spawn(move || {
            for _ in 0..50 {
                std::thread::sleep(std::time::Duration::from_millis(2));
                e2.increment_epoch();
            }
        });
        let inst = Linker::new(&engine)
            .instantiate(&mut store, &module)
            .unwrap();
        let spin = inst.get_typed_func::<(), ()>(&mut store, "spin").unwrap();
        let err = spin
            .call(&mut store, ())
            .expect_err("spin must be preempted");
        let _ = h.join();
        assert!(
            matches!(err.downcast_ref::<Trap>(), Some(Trap::Interrupt)),
            "epoch interruption must still fire under memory_may_move(false), got: {err:?}"
        );
    }

    // P5: >4 GiB composed regions UNDER GIRDER'S ENGINE CONFIG. Not heavy:
    // with `memory_may_move(false)` + bounded `MemoryType` (both already in
    // `GirderEngine`), three 2 GiB imported regions are ~6 GiB *virtual*
    // address space but only the touched pages fault in (<1 MiB RSS) — same
    // sparse technique tvm-wasm's own `cross_region_above_4gib` uses. It's
    // `#[ignore]`d (not because it's slow — it runs in ms — but to keep the
    // PR-gate test process's address-space reservation bounded, and because
    // tvm-wasm already gates the composition mechanism directly). Opt in:
    // `cargo test -p girder-wasmtime -- --ignored`.
    #[test]
    #[ignore = "reserves ~6 GiB virtual addr space; mechanism gated upstream — opt-in"]
    fn p5_compose_above_4gib_under_girder_config() {
        use tvm_wasmtime::{create_imported_in_store, prelude::RegionKind, TvmHost};

        const RB: u32 = 1u32 << 31; // 2 GiB per region
        const N: u16 = 3; // 6 GiB aggregate > the 4 GiB single-memory ceiling
        let engine = Engine::new(&merged_config(false)).unwrap(); // == GirderEngine
        let mut store = Store::new(&engine, TvmHost::new());
        // epoch_interruption(true) ⇒ default deadline 0 (instant Interrupt);
        // Girder sets it per-store in spawn. Far out here — not preemption.
        store.set_epoch_deadline(u64::MAX);
        for _ in 0..N {
            create_imported_in_store(&mut store, RegionKind::HotHeap, RB).unwrap();
        }
        assert!(
            RB as u64 * N as u64 > (1u64 << 32),
            "aggregate must exceed 4 GiB"
        );

        // Sparse sentinels at start / middle / end-8 of each region — the
        // middle/end offsets sit well past 1 GiB within a region, and the
        // aggregate spans >4 GiB.
        let offsets = [0u32, RB / 2, RB - 8];
        for r in 0..N {
            let mem = store.data().imported_region(r).unwrap().memory();
            let base = 0xDEAD_0000_0000_0000u64 | r as u64;
            for (s, off) in offsets.iter().enumerate() {
                let v = base.wrapping_add(s as u64 * 0x1_0000);
                mem.write(&mut store, *off as usize, &v.to_le_bytes())
                    .unwrap();
            }
        }

        let names: Vec<(String, Memory)> = store
            .data()
            .imported
            .iter()
            .map(|r| (r.import_name(), r.memory()))
            .collect();
        let wat = r#"(module
          (import "tvm" "r0" (memory $r0 1))
          (import "tvm" "r1" (memory $r1 1))
          (import "tvm" "r2" (memory $r2 1))
          (func (export "g0") (param i32) (result i64) (i64.load $r0 (local.get 0)))
          (func (export "g1") (param i32) (result i64) (i64.load $r1 (local.get 0)))
          (func (export "g2") (param i32) (result i64) (i64.load $r2 (local.get 0))))"#;
        let module = Module::new(&engine, wat).unwrap();
        let mut linker: Linker<TvmHost> = Linker::new(&engine);
        for (n, m) in &names {
            linker.define(&store, "tvm", n, *m).unwrap();
        }
        let inst = linker.instantiate(&mut store, &module).unwrap();
        for r in 0..N {
            let g = inst
                .get_typed_func::<i32, i64>(&mut store, &format!("g{r}"))
                .unwrap();
            let base = 0xDEAD_0000_0000_0000u64 | r as u64;
            for (s, off) in offsets.iter().enumerate() {
                let expected = base.wrapping_add(s as u64 * 0x1_0000);
                let got = g.call(&mut store, *off as i32).unwrap() as u64;
                assert_eq!(
                    got, expected,
                    "region {r} off {off}: composed >4 GiB read-back must match"
                );
            }
        }
    }
}
