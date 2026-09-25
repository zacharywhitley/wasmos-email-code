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
use wasmtime::{Config, Engine, Module, Store};
// wasmtime::SharedMemory retired 2026-09-24 (Stage 2 migration):
// SharedRegion.mem is now wasmos_runtime_api::SharedMemory.

// Phase 6.5.e Session F (2026-09-02): all four wit-bindgen
// blocks (`bind` / `bind_loop` / `bind_tvm` / `bind_control`)
// retired. Every actor flavor (Turn / TurnWasi / Loop / Tvm /
// Control) runs on the wasmos-native install + guest-export
// path — see the actor-instance impls below + the
// `control_ctl_wasmos` and `actor_host_wasmos` modules for the
// mirror WitBridge-derived types replacing the bindgen-
// generated ones.

/// T1: re-exported so `girder-runtime` (which depends on this crate, not
/// tvm-wasmtime directly) can own/clone the shared substrate.
pub use tvm_wasmtime::SharedTvmHost;
/// S6-B (spike S6 D2): the *raw imports* fast path needs `AsMut<TvmHost>`
/// (no shared variant upstream), so raw-tvm actors own a per-actor host.
pub use tvm_wasmtime::TvmHost;

// Session F: `use bind::girder::actor::types as wit` retired
// alongside its bindgen source. Local references to `wit::*`
// types elsewhere in this file re-target at `actor_host_wasmos`
// mirror types in the same commit.

// ADR-0029 Phase 6.5.e Session 1 (2026-09-02) — wasmos-native
// install path for the control-actor's `girder:host/ctl@0.1.0`
// import. Retires the wit-bindgen `Host` impl on ControlHostState
// (deleted below) in favour of `#[host_iface(sync)]` on
// `ControlCtlHost` routed through the wasmos v48 sync bridge.
pub mod control_ctl_wasmos;

// ADR-0029 Phase 6.5.e Session 2 (2026-09-02) — wasmos-native
// install path for the `girder:actor/host@0.1.0` interface every
// actor (turn / loop / tvm) imports. Retires the wit-bindgen
// `Host` impl on HostState (deleted below) via `#[host_iface]`
// (async) on `ActorHostWasmos` routed through the wasmos v48
// async bridge, with `&mut HostState` pulled per call from
// `ctx.consumer_state`.
pub mod actor_host_wasmos;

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
///
/// # Phase 6.5.e Session F+ (2026-09-02) — cleanup pass
///
/// Post-D1-arc, wasmos owns the WASI context (via
/// `ExecutionContext::wasi`) and the memory-limit enforcement
/// (via `ExecutionLimits::memory_bytes`). HostState shed:
/// - `wasi: wasmtime_wasi::WasiCtx` + `wasi_table: ResourceTable`
///   (wasmos manages these inside AdapterHostState)
/// - `max_memory_bytes` + `mem_tripped` (enforcement moved to
///   wasmos; classification recovers via
///   `classify_wasmos_failure`'s rust_oom pattern)
/// - `impl wasmtime_wasi::WasiView for HostState` (dead)
/// - `impl wasmtime::ResourceLimiter for HostState` (dead)
pub struct HostState {
    pub self_ref: crate::actor_host_wasmos::ActorRef,
    /// Epoch slices consumed by the current turn (reset each turn). The epoch
    /// callback yields under budget and traps over it (§7.4/§8.4).
    turn_slices: u64,
    max_turn_slices: u64,
    /// Linear-memory budget (§13.2). Post-D1: dead-weight on the
    /// wasmos-native actor path (wasmos enforces via
    /// `ExecutionLimits::memory_bytes`), but still consulted by
    /// the SIR + imported_tvm paths that keep Store<HostState> on
    /// the wasmtime-native side. `mem_tripped` lets a fatal error
    /// be classified `ResourceExhausted` rather than a plain
    /// `Trap` on those paths (§8.4).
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
    tvm: tvm_wasmtime::PerActorTvmHost,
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
            self_ref: crate::actor_host_wasmos::ActorRef {
                name: name.0.clone(),
                incarnation: crate::actor_host_wasmos::IncarnationId {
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

/// ResourceLimiter kept for the SIR + imported_tvm actor paths
/// that still consume `Store<HostState>` on the wasmtime-native
/// side. The D1-arc actor paths (Turn / TurnWasi / Loop / Tvm /
/// Control) don't need this — wasmos enforces via
/// `ExecutionLimits::memory_bytes`, and memory-exhaustion
/// classification recovers through `classify_wasmos_failure`'s
/// rust_oom backtrace pattern.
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

// Phase 6.5.e Session 2 (2026-09-02): `impl
// bind::girder::actor::host::Host for HostState` retired here.
// The interface's 10 methods now dispatch through
// [`crate::actor_host_wasmos::ActorHostWasmos`] via the wasmos
// v48 async bridge, with `&mut HostState` pulled per call from
// `ctx.consumer_state::<HostState>()`. See
// `crate::actor_host_wasmos` module docs for the design.

// Phase 6.5.e Session 2 retired the `caller_incarnation` and
// `route` associated fns on HostState + `cap_check_to_wit` helper —
// they were exclusive to the deleted `impl bind::girder::actor::
// host::Host for HostState` block. The equivalents now live in
// `crate::actor_host_wasmos` as `caller_incarnation(&wit::ActorRef)`,
// `route_via`, and `cap_check_to_mirror` respectively.

pub(crate) fn tracing_event(level: tracing::Level, msg: &str) {
    match level {
        tracing::Level::TRACE => tracing::trace!(target: "girder::guest", "{msg}"),
        tracing::Level::DEBUG => tracing::debug!(target: "girder::guest", "{msg}"),
        tracing::Level::INFO => tracing::info!(target: "girder::guest", "{msg}"),
        tracing::Level::WARN => tracing::warn!(target: "girder::guest", "{msg}"),
        tracing::Level::ERROR => tracing::error!(target: "girder::guest", "{msg}"),
    }
}

/// Epoch ticker period — the runtime's reduction clock (§7.4).
const EPOCH_PERIOD: std::time::Duration = std::time::Duration::from_millis(1);
/// Epochs a running guest may consume before it yields back to Tokio.
pub(crate) const EPOCH_SLICE: u64 = 5;

/// Session D (2026-09-02) — engine-epoch tick period for the
/// wasmos-native runtime. Matches girder's §7.4 fairness cadence
/// so TurnActorInstance's `TurnFairness` epoch callback fires
/// periodically during a `handle()` call. Fine-grained enough
/// that a runaway actor gets preempted within ~10ms; coarse
/// enough that ticker overhead is negligible.
pub(crate) const EPOCH_TICK_MS: u64 = 10;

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
    /// Compile-once cache for core modules used by the §23 escape-hatch
    /// TVM actor paths (raw-tvm / shared-raw-tvm / imported-tvm — see
    /// [`RawTvmActorInstance`] et al.). Component-flavored actors are
    /// now on the wasmos path and cache into `wasmos_components` below;
    /// the SIR actor also caches into `wasmos_components`'s sibling
    /// [`wasmos_runtime_api::CompiledModule`] map (accessed through
    /// [`GirderEngine::load_module_wasmos`]).
    modules: Arc<Mutex<HashMap<String, Module>>>,
    /// Whether §7.4 epoch preemption is active. `false` only for the fairness
    /// demonstration (the cooperative-starvation counterfactual).
    preempt: bool,
    /// Kept solely so the epoch thread is stopped + joined on last-clone drop.
    _ticker: Option<Arc<Ticker>>,
    /// ADR-0029 Phase 6.5.e Session 4 (2026-09-02) — wasmos-native
    /// Runtime for actor flavors migrated off wit-bindgen instance
    /// dispatch. Currently only ControlActorInstance uses this;
    /// Sessions 5-7 migrate the other actor types and the wasmtime
    /// `engine` field above eventually retires. Uses a separate
    /// `WasmtimeV48Runtime` (its own wasmtime::Engine under the
    /// hood) — wasmos's Runtime abstraction owns its engine and
    /// can't share girder's tuned one. That's fine for the control-
    /// actor (cold-path trusted policy, no need for epoch preemption
    /// or the perf tunings) and each subsequent migrated actor
    /// gets an interim two-engine window until the whole set is
    /// on wasmos.
    wasmos_runtime: Arc<dyn wasmos_runtime_api::Runtime>,
    /// Compile-once cache for wasmos-side components — path-keyed
    /// mirror of the `components` cache above. Only populated by
    /// `load_component_wasmos`; a component loaded by both paths
    /// gets compiled twice (once per engine) which is the intended
    /// interim cost.
    wasmos_components: Arc<Mutex<HashMap<String, wasmos_runtime_api::CompiledComponent>>>,
    /// Additional wasmos `HostImports` composed into every
    /// component-flavored actor's linker at spawn time. Empty by
    /// default; populated by [`GirderEngine::add_host_imports`] (or
    /// its `Runtime::add_host_imports` delegate) BEFORE spawning
    /// actors that need extra host interfaces (e.g. cognition's
    /// `host:onnx-runtime@0.1.0`). Silent-override semantics per
    /// `HostImports::register` — the extras run AFTER Girder's own
    /// composite so an extra registration with the same interface
    /// name wins.
    extra_host_imports: Arc<Mutex<wasmos_runtime_api::HostImports>>,
    /// Optional `wasi:filesystem` preopens granted to every
    /// TurnWasi-flavored actor at spawn time. Empty by default
    /// (matching the sandboxed-out-of-the-box invariant); populated
    /// via [`GirderEngine::add_wasi_preopen`] BEFORE spawning
    /// actors whose component reads bundle bytes / config files
    /// through wasi:fs. Same pattern as `extra_host_imports`.
    ///
    /// Enables the specific host-trait wiring cognition's
    /// `inference-provider-ort` needs when built without the
    /// `wasmos-artifact-service` feature — the provider reads
    /// model weights from a WASI-preopened `/models/<name>/`
    /// directory. Without a preopen the provider surfaces
    /// `inference-error::model-not-found` on every `load`.
    extra_wasi_preopens: Arc<Mutex<Vec<wasmos_runtime_api::Preopen>>>,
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

        // Phase 6.5.e Session 4 + D (2026-09-02): construct the
        // wasmos-native Runtime alongside the tuned wasmtime::Engine.
        // Session D adds the epoch_tick_period matching girder's
        // §7.4 fairness cadence so TurnActorInstance's
        // TurnFairness callback fires periodically.
        //
        // Girder migration Stage 1 (2026-09-24, plan `9f3b8d9a6`):
        // when `preempt=true`, share girder's tuned wasmtime::Engine
        // with the wasmos-native Runtime via `from_engine` so a
        // SharedMemory created through the wasmos runtime composes
        // with actor instances on the wasmtime side (SIR migration
        // prerequisite — see walkthrough §11.1). Pass
        // `.with_consume_fuel(false)` because girder's Config never
        // sets `consume_fuel(true)` (walkthrough §11.1 Option A);
        // wasmos then skips the per-instantiate `Store::set_fuel`
        // sentinel that would otherwise trap on this engine.
        //
        // When `preempt=false` (fairness demo counterfactual),
        // girder's engine also lacks `epoch_interruption(true)`, so
        // wasmos's `Store::set_epoch_deadline` would trap.
        // Fall back to the historical `new()` path which builds a
        // separate wasmos-owned engine — the demo case never
        // exercises SIR memory sharing across the two engines.
        let wasmos_config = wasmos_runtime_api::RuntimeConfig {
            epoch_tick_period: if preempt {
                Some(std::time::Duration::from_millis(EPOCH_TICK_MS))
            } else {
                None
            },
            ..Default::default()
        };
        let wasmos_runtime: Arc<dyn wasmos_runtime_api::Runtime> = if preempt {
            Arc::new(
                wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime::from_engine(
                    engine.clone(),
                    wasmos_config.with_consume_fuel(false),
                )
                .map_err(|e| {
                    wasmtime::Error::msg(format!("WasmtimeV48Runtime::from_engine: {e}"))
                })?,
            )
        } else {
            Arc::new(
                wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime::new(wasmos_config).map_err(|e| {
                    wasmtime::Error::msg(format!("WasmtimeV48Runtime construction: {e}"))
                })?,
            )
        };

        Ok(Self {
            engine,
            modules: Arc::new(Mutex::new(HashMap::new())),
            preempt,
            _ticker: ticker,
            wasmos_runtime,
            wasmos_components: Arc::new(Mutex::new(HashMap::new())),
            extra_host_imports: Arc::new(Mutex::new(wasmos_runtime_api::HostImports::new())),
            extra_wasi_preopens: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// Append a `HostImports` composite that every subsequently-spawned
    /// component-flavored actor gets merged into its linker. Silent-
    /// override semantics: an interface registered here beats any
    /// same-named interface Girder itself composes.
    ///
    /// Idempotent-safe to call multiple times — additions accumulate.
    /// Actors already spawned when this is called do NOT retroactively
    /// receive the new imports; register everything you need BEFORE
    /// spawning.
    ///
    /// Motivation: downstream integrators (cognition's Piper-on-Girder
    /// pilot per `docs/spec/piper-on-girder.md`) need to inject their
    /// own host satisfiers (e.g. `host:onnx-runtime@0.1.0`) into
    /// actor linkers. Before this hook they had no seam — the
    /// composite was built entirely inside the actor-spawn paths.
    pub fn add_host_imports(&self, extras: wasmos_runtime_api::HostImports) {
        let mut slot = self.extra_host_imports.lock().unwrap();
        let mut merged = std::mem::take(&mut *slot);
        for (iface, handler) in extras.iter() {
            merged = merged.register(iface.to_string(), handler.clone());
        }
        *slot = merged;
    }

    /// Snapshot the currently-registered extras. Used at actor-spawn
    /// time to merge into the local composite. Cloned; safe to hand
    /// off across await points.
    pub(crate) fn extra_host_imports_snapshot(&self) -> wasmos_runtime_api::HostImports {
        self.extra_host_imports.lock().unwrap().clone()
    }

    /// Grant a `wasi:filesystem` preopen to every subsequently-
    /// spawned TurnWasi-flavored actor. Idempotent-safe;
    /// accumulates. Actors already spawned when this is called
    /// do NOT retroactively receive the new preopen.
    ///
    /// Motivation: cognition's `inference-provider-ort` (when
    /// built without the `wasmos-artifact-service` feature)
    /// reads model weights from `/models/<name>/*.onnx` via
    /// `wasi:filesystem`. Without a preopen it surfaces
    /// `inference-error::model-not-found` on every `load`.
    /// A host-side embedder that wants to serve real MONAI
    /// bundles from a local directory calls this before
    /// spawning:
    ///
    /// ```ignore
    /// use girder_wasmtime::GirderEngine;
    /// use wasmos_runtime_api::Preopen;
    /// let engine = GirderEngine::new()?;
    /// engine.add_wasi_preopen(Preopen::read_only(
    ///     "/tmp/monai-bundle-cache", "/models",
    /// ));
    /// ```
    pub fn add_wasi_preopen(&self, preopen: wasmos_runtime_api::Preopen) {
        self.extra_wasi_preopens.lock().unwrap().push(preopen);
    }

    /// Snapshot the currently-registered preopens. Used at
    /// actor-spawn time (TurnWasi path only) to seed the
    /// `WasiEnvironment` with. Cloned; safe across awaits.
    pub(crate) fn extra_wasi_preopens_snapshot(&self) -> Vec<wasmos_runtime_api::Preopen> {
        self.extra_wasi_preopens.lock().unwrap().clone()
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

    /// Compile once, reuse (§10.4). Subsequent spawns of the same
    /// component clone the cached [`CompiledComponent`] and only pay
    /// instantiation cost. Loads bytes from `path`, compiles via the
    /// wasmos-native Runtime.
    ///
    /// Girder migration Stage 6 (2026-09-24) retired the legacy
    /// `load_component` variant that returned a raw
    /// `wasmtime::component::Component`; every component-flavored actor
    /// (Turn / Loop / Control / TvmTurn) went through this path
    /// already, so the legacy cache was dead code.
    pub async fn load_component_wasmos(
        &self,
        path: &str,
    ) -> wasmos_runtime_api::RuntimeResult<wasmos_runtime_api::CompiledComponent> {
        if let Some(c) = self.wasmos_components.lock().unwrap().get(path) {
            return Ok(c.clone());
        }
        let bytes = std::fs::read(path).map_err(|e| {
            wasmos_runtime_api::RuntimeError::msg(format!(
                "load_component_wasmos: read {path:?}: {e}"
            ))
        })?;
        let compiled = self
            .wasmos_runtime
            .compile_component(
                wasmos_runtime_api::ComponentSource::Bytes {
                    bytes: wasmos_runtime_api::Bytes::from(bytes),
                    name: Some(path.to_string()),
                },
                wasmos_runtime_api::CompileOptions::default(),
            )
            .await?;
        self.wasmos_components
            .lock()
            .unwrap()
            .insert(path.to_string(), compiled.clone());
        Ok(compiled)
    }

    /// Borrow the wasmos-native Runtime this engine wraps. Consumers
    /// (`ControlActorInstance` today, more actor types in Sessions
    /// 5-7) reach through this to `instantiate` compiled components
    /// against a wasmos [`ExecutionContext`].
    pub fn wasmos_runtime(&self) -> &Arc<dyn wasmos_runtime_api::Runtime> {
        &self.wasmos_runtime
    }

    // Phase 6.5.e Session F (2026-09-02): `linker` + `linker_opts`
    // retired. All four actor flavors now instantiate via
    // `wasmos_runtime.instantiate(compiled, ctx)` with the
    // HostImports composite built in each actor's spawn method.
    // No caller left inside girder for the wasmtime-Linker install
    // path; the wasmtime `engine` field on `GirderEngine` continues
    // to be held because the wasmos v48 install-path bridges
    // (still used by other wasmos consumers) refer to it as a
    // handle, but girder itself doesn't hand out a Linker anymore.
}

#[cfg(test)]
mod extra_host_imports_tests {
    //! Unit smoke for the extra-host-imports hook (§10.4 / Piper-
    //! on-Girder pilot).  Verifies that `add_host_imports` and
    //! `extra_host_imports_snapshot` round-trip through the
    //! shared Arc<Mutex<HostImports>> slot on `GirderEngine`, and
    //! that Clones of the same engine share the slot.
    //!
    //! Doesn't spawn an actor — that path is exercised end-to-end
    //! by the cognition-side integration in the Piper-on-Girder
    //! pilot (docs/spec/piper-on-girder.md).
    use super::*;
    use std::sync::Arc;
    use wasmos_runtime_api::{HostCall, HostCallContext, HostImports, RuntimeResult};

    struct FakeHandler;

    #[async_trait::async_trait]
    impl HostCall for FakeHandler {
        async fn call(
            &self,
            _ctx: &mut HostCallContext<'_>,
            _method: &str,
            _args: Vec<wasmos_runtime_api::Value>,
        ) -> RuntimeResult<Vec<wasmos_runtime_api::Value>> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn add_and_snapshot_roundtrip() {
        let engine = GirderEngine::new().expect("engine");
        let extras = HostImports::new().register("cognition:demo/a@0.1.0", Arc::new(FakeHandler));
        engine.add_host_imports(extras);

        let snap = engine.extra_host_imports_snapshot();
        assert_eq!(snap.len(), 1);
        assert!(snap.get("cognition:demo/a@0.1.0").is_some());
        assert!(snap.get("cognition:demo/b@0.1.0").is_none());
    }

    #[test]
    fn additions_accumulate_and_share_across_clones() {
        let engine = GirderEngine::new().expect("engine");
        let clone = engine.clone();

        engine.add_host_imports(
            HostImports::new().register("cognition:demo/a@0.1.0", Arc::new(FakeHandler)),
        );
        clone.add_host_imports(
            HostImports::new().register("cognition:demo/b@0.1.0", Arc::new(FakeHandler)),
        );

        // Clones share the same Arc<Mutex<HostImports>> slot, so
        // both additions are visible from either handle.
        let snap = engine.extra_host_imports_snapshot();
        assert_eq!(snap.len(), 2);
        assert!(snap.get("cognition:demo/a@0.1.0").is_some());
        assert!(snap.get("cognition:demo/b@0.1.0").is_some());
    }
}

/// One instantiated turn-based component actor.
///
/// # Phase 6.5.e Session D (2026-09-02) — wasmos-native migration
///
/// Owns a wasmos [`Instance`](wasmos_runtime_api::Instance) rather
/// than a wasmtime `Store<HostState>` + `bind::TurnActor`. Guest
/// exports (`init`, `handle`) dispatch through cached
/// [`ExportHandle`](wasmos_runtime_api::ExportHandle)s. Host imports
/// (`girder:actor/host@0.1.0`) route through the wasmos-native
/// `#[host_iface]` handler in [`crate::actor_host_wasmos`], which
/// pulls `&mut HostState` from `ctx.consumer_state`. Fairness
/// preemption uses the wasmos [`crate::actor_host_wasmos::TurnFairness`]
/// EpochCallback driven by the engine ticker
/// [`GirderEngine::new`] spawns.
pub struct TurnActorInstance {
    instance: wasmos_runtime_api::Instance,
    handle_handle: wasmos_runtime_api::ExportHandle,
    /// Optional cancel-flag clone for the girder `Runtime::kill_actor`
    /// path — trips the epoch callback into a trap on the next tick.
    /// Same Arc that lives inside consumer_state<HostState>.routing.
    cancel: Option<Arc<AtomicBool>>,
}

impl TurnActorInstance {
    /// Instantiate + run `init` once (lifecycle INITIALIZING → READY, §5.5).
    ///
    /// Post-Session-D signature: takes a wasmos
    /// [`CompiledComponent`](wasmos_runtime_api::CompiledComponent)
    /// (from [`GirderEngine::load_component_wasmos`]) rather than
    /// a `wasmtime::component::Component`.
    #[allow(clippy::too_many_arguments)]
    pub async fn spawn(
        engine: &GirderEngine,
        compiled: &wasmos_runtime_api::CompiledComponent,
        name: &ActorName,
        incarnation: IncarnationId,
        init_args: &[u8],
        limits: ActorLimits,
        routing: RoutingCtx,
        wasi: bool,
    ) -> wasmos_runtime_api::RuntimeResult<Self> {
        let cancel = routing.cancel.clone();
        let hs = HostState::new(name, incarnation, limits).with_routing(routing);
        let per_actor_tvm = hs.tvm.clone();

        // Build the composite HostImports: girder:actor/host +
        // tvm:memory (for tvm actors) — the ExecutionContext
        // dispatches to whichever the guest imports.
        let mut host_imports = crate::actor_host_wasmos::build_actor_host_imports_composite();
        host_imports = tvm_wasmtime::wasmos_bindings::install_tvm_imports_per_actor_budget(
            host_imports,
            per_actor_tvm,
        );
        for (iface, handler) in engine.extra_host_imports_snapshot().iter() {
            host_imports = host_imports.register(iface.to_string(), handler.clone());
        }

        let mut ctx = wasmos_runtime_api::ExecutionContext::default()
            .with_memory_limit(limits.max_memory_bytes as u64)
            .with_host_imports(host_imports)
            .with_consumer_state(hs)
            .with_epoch_callback(Arc::new(crate::actor_host_wasmos::TurnFairness));

        // TurnWasi flavor: expose the sandboxed wasi:cli/wasi:io/
        // wasi:filesystem/wasi:clocks/wasi:random surface so C++
        // guests built with wasi-sdk (which import wasi:io/streams,
        // wasi:cli/environment, etc.) can link. Default = no host
        // stdio, no preopens, no network — the actor is still a
        // hermetic Turn actor, just one whose guest is a full wasi
        // component rather than a bare girder:actor implementer.
        //
        // The engine's `add_wasi_preopen(...)` hook grants
        // wasi:filesystem preopens BEFORE spawn — used by
        // downstream integrators whose guest reads bundle bytes
        // via wasi:fs (e.g. cognition's inference-provider-ort
        // without the wasmos-artifact-service feature).
        if wasi {
            let mut env = wasmos_runtime_api::WasiEnvironment::sandboxed();
            for preopen in engine.extra_wasi_preopens_snapshot() {
                env = env.with_preopen(preopen);
            }
            ctx = ctx.with_wasi(env);
        }

        let mut instance = engine.wasmos_runtime.instantiate(compiled, ctx).await?;

        // Cache export handles for init + handle.
        let init_handle = instance.get_export("girder:actor/turn@0.1.0#init").await?;
        let handle_handle = instance
            .get_export("girder:actor/turn@0.1.0#handle")
            .await?;

        // Call init(list<u8>) -> result<_, actor-error>.
        let out = instance
            .call_export_handle(
                &init_handle,
                &[wasmos_runtime_api::Value::Bytes(
                    wasmos_runtime_api::Bytes::copy_from_slice(init_args),
                )],
            )
            .await?;
        parse_turn_init_result(&out)?;

        Ok(Self {
            instance,
            handle_handle,
            cancel,
        })
    }

    /// One turn. `Ok` = instance still alive (a reply or a graceful
    /// guest `actor-error`); `Err` = a fatal trap/deadline/resource error —
    /// the instance is dead and the incarnation must terminate (S0 D8, §8.4).
    pub async fn handle(
        &mut self,
        msg: crate::actor_host_wasmos::Message,
    ) -> wasmos_runtime_api::RuntimeResult<TurnOutcome> {
        use wasmos_runtime_api::WitBridge;
        // Fresh per-turn deadline budget is set inside the epoch
        // callback itself (it resets on entering handle via the
        // next callback tick).
        let arg = msg.to_value();
        let out = self
            .instance
            .call_export_handle(&self.handle_handle, &[arg])
            .await?;
        parse_handle_result(&out)
    }

    /// Whether the linear-memory budget was hit (for failure classification).
    ///
    /// Post-Session-D: returns `false` unconditionally under the
    /// wasmos-native path. wasmos's memory-limit enforcement lives
    /// in `AdapterHostState`'s ResourceLimiter impl, which is
    /// now surfaced through
    /// [`wasmos_runtime_api::Instance::memory_limit_tripped`]
    /// (Phase 6.5.e follow-up primitive). Reads that flag —
    /// true iff the ResourceLimiter has vetoed at least one
    /// memory.grow beyond ExecutionLimits::memory_bytes on this
    /// instance. Girder's `classify_wasmos_failure` consumes
    /// this to distinguish memory-exhaustion from generic
    /// traps.
    pub fn mem_tripped(&self) -> bool {
        self.instance.memory_limit_tripped()
    }

    /// Optional access to the actor's cancel Arc for external
    /// signalling (`Runtime::kill_actor` bridge). None when the
    /// routing had no cancel Arc attached.
    pub fn cancel_arc(&self) -> Option<&Arc<AtomicBool>> {
        self.cancel.as_ref()
    }
}

// ── Session D helpers: parse wasmos Value returns from the two
//    turn-actor export methods ────────────────────────────────

/// Parse `init(list<u8>) -> result<_, actor-error>` return.
fn parse_turn_init_result(
    vals: &[wasmos_runtime_api::Value],
) -> wasmos_runtime_api::RuntimeResult<()> {
    match vals {
        [wasmos_runtime_api::Value::Result(Ok(_))] => Ok(()),
        [wasmos_runtime_api::Value::Result(Err(payload))] => {
            let msg = format!("actor init failed: {payload:?}");
            Err(wasmos_runtime_api::RuntimeError::msg(msg))
        }
        other => Err(wasmos_runtime_api::RuntimeError::msg(format!(
            "actor init: unexpected return shape: {other:?}"
        ))),
    }
}

/// Parse `handle(message) -> result<list<u8>, actor-error>` return
/// into girder's `TurnOutcome` shape.
fn parse_handle_result(
    vals: &[wasmos_runtime_api::Value],
) -> wasmos_runtime_api::RuntimeResult<TurnOutcome> {
    match vals {
        [wasmos_runtime_api::Value::Result(Ok(payload))] => {
            let bytes = match payload.as_deref() {
                Some(wasmos_runtime_api::Value::Bytes(b)) => b.to_vec(),
                Some(wasmos_runtime_api::Value::List(elems)) => {
                    // Fall-back: list<u8> materialised as Value::List
                    // (older marshal shape).
                    elems
                        .iter()
                        .map(|v| match v {
                            wasmos_runtime_api::Value::U8(b) => Ok(*b),
                            other => Err(wasmos_runtime_api::RuntimeError::msg(format!(
                                "handle Ok payload: expected u8, got {other:?}"
                            ))),
                        })
                        .collect::<wasmos_runtime_api::RuntimeResult<Vec<u8>>>()?
                }
                None => Vec::new(),
                other => {
                    return Err(wasmos_runtime_api::RuntimeError::msg(format!(
                        "handle Ok payload: expected Value::Bytes, got {other:?}"
                    )));
                }
            };
            Ok(TurnOutcome::Reply(bytes))
        }
        [wasmos_runtime_api::Value::Result(Err(payload))] => {
            // actor-error variant — extract the clean inner
            // message matching the wit-bindgen path's
            // `actor_error_msg` output. Shape of the payload:
            // `Value::Variant { discriminant, payload: Some
            // (Box::new(Value::String(msg))) }`. Discriminants
            // are `invalid-message` and `internal`.
            let msg = match payload.as_deref() {
                Some(wasmos_runtime_api::Value::Variant {
                    discriminant,
                    payload,
                }) => {
                    let inner = match payload.as_deref() {
                        Some(wasmos_runtime_api::Value::String(s)) => s.clone(),
                        Some(v) => format!("{v:?}"),
                        None => String::new(),
                    };
                    if discriminant == "invalid-message" {
                        format!("invalid-message: {inner}")
                    } else {
                        // `internal` prefix stripped — matches
                        // the wit-bindgen `wit::ActorError::
                        // Internal(s) => s` shape.
                        inner
                    }
                }
                other => format!("{other:?}"),
            };
            Ok(TurnOutcome::ActorError(msg))
        }
        other => Err(wasmos_runtime_api::RuntimeError::msg(format!(
            "handle: unexpected return shape: {other:?}"
        ))),
    }
}

// Phase 6.5.e Session F (2026-09-02): `actor_error_msg`
// retired — its equivalent logic now lives inside
// `parse_handle_result` on the wasmos-native path, unwrapping
// the Value::Variant directly rather than routing through the
// bindgen-generated ActorError enum.

/// S12 (spike S12 / D5): the supervisor's restart-vs-escalate decision, as
/// returned by a wasm **control-actor**. The host *executes* it; the
/// control-actor only chooses it (docs/S12-control-plane-as-wasm-actor.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlDecision {
    Restart,
    Escalate,
}

// Phase 6.5.e Session 4: `From<bind_control::...::Decision> for
// ControlDecision` retired here — the bindgen source type no
// longer exists. The replacement is
// `From<control_ctl_wasmos::WitDecision> for ControlDecision`
// in the control_ctl_wasmos module.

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
/// # Phase 6.5.e Session 4 (2026-09-02) — GUEST-side wasmos migration
///
/// Both the HOST-side (Session 1) and GUEST-side dispatch now run
/// entirely through wasmos primitives. Fields:
///
/// - `instance` — the wasmos [`Instance`](wasmos_runtime_api::Instance)
///   produced by `runtime.instantiate(compiled, ExecutionContext {
///   host_imports: build_control_ctl_host_imports(driver, timer),
///   ..default })`. Owns the underlying wasmtime store internally.
/// - `on_child_exit_handle` + `tick_handle` — export handles cached
///   at spawn time so per-call dispatch skips the export lookup.
/// - `timer_slot` — same Arc<Mutex<Option<u32>>> shared with the
///   `girder:host/ctl` handler and read back via
///   [`Self::requested_timer`].
///
/// The wit-bindgen `bind_control::Control::instantiate_async` +
/// `call_init` / `call_on_child_exit` / `call_tick` chain is
/// entirely retired; the `pub mod bind_control` block was deleted
/// with this session.
///
/// # Two-engine window
///
/// The GirderEngine currently holds both a tuned `wasmtime::Engine`
/// (used by turn/loop/tvm actor flavors) and a wasmos-native
/// `WasmtimeV48Runtime` (used by this ControlActorInstance).
/// Components loaded by both paths compile twice (once per engine).
/// Sessions 5-7 migrate the other actor flavors to wasmos, at which
/// point the wasmtime engine field on GirderEngine retires.
pub struct ControlActorInstance {
    instance: wasmos_runtime_api::Instance,
    on_child_exit_handle: wasmos_runtime_api::ExportHandle,
    tick_handle: wasmos_runtime_api::ExportHandle,
    /// #2f timer slot — captured at `spawn` time, shared with the
    /// wasmos-native `ControlCtlHost` handler.
    timer_slot: Arc<Mutex<Option<u32>>>,
}

impl ControlActorInstance {
    /// Instantiate + run `init` once (policy configuration; empty args = the
    /// policy's built-in defaults). `driver` backs the `girder:host/ctl`
    /// imports the control-actor may call.
    ///
    /// Post-Session-4 signature: takes a wasmos [`CompiledComponent`]
    /// (from [`GirderEngine::load_component_wasmos`]) rather than a
    /// `wasmtime::component::Component` — the whole instantiation
    /// runs on the wasmos-native path.
    pub async fn spawn(
        engine: &GirderEngine,
        compiled: &wasmos_runtime_api::CompiledComponent,
        init_args: &[u8],
        driver: Arc<dyn ControlDriver>,
    ) -> wasmos_runtime_api::RuntimeResult<Self> {
        let timer_slot = Arc::new(Mutex::new(None));
        let ctx = wasmos_runtime_api::ExecutionContext {
            host_imports: crate::control_ctl_wasmos::build_control_ctl_host_imports(
                driver,
                Arc::clone(&timer_slot),
            ),
            ..wasmos_runtime_api::ExecutionContext::default()
        };
        let mut instance = engine.wasmos_runtime.instantiate(compiled, ctx).await?;

        // Cache export handles for the on-child-exit / tick methods.
        // Naming convention: `<interface>#<method>` — wasmos's
        // ExportHandle resolves against the guest's exported
        // interface. The control-actor's exports live on
        // `girder:control/control-lifecycle`.
        let init_handle = instance
            .get_export("girder:control/control-lifecycle@0.1.0#init")
            .await?;
        let on_child_exit_handle = instance
            .get_export("girder:control/control-lifecycle@0.1.0#on-child-exit")
            .await?;
        let tick_handle = instance
            .get_export("girder:control/control-lifecycle@0.1.0#tick")
            .await?;

        // init(args: list<u8>) -> result<_, string>
        let init_arg =
            wasmos_runtime_api::Value::Bytes(wasmos_runtime_api::Bytes::copy_from_slice(init_args));
        let init_out = instance
            .call_export_handle(&init_handle, &[init_arg])
            .await?;
        parse_init_result(&init_out)?;

        Ok(Self {
            instance,
            on_child_exit_handle,
            tick_handle,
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
    ) -> wasmos_runtime_api::RuntimeResult<ControlDecision> {
        use wasmos_runtime_api::WitBridge as _;
        let exit = crate::control_ctl_wasmos::ChildExit {
            name: name.to_string(),
            failure: crate::control_ctl_wasmos::WitFailureClass::from(failure),
            restarts,
        };
        let arg = exit.to_value();
        let out = self
            .instance
            .call_export_handle(&self.on_child_exit_handle, &[arg])
            .await?;
        let decision = parse_decision(&out)?;
        Ok(decision.into())
    }

    /// #2f: the proactive-timer interval the control-actor requested via
    /// `host.set-timer` during `init` (`None` = no timer). The runtime reads
    /// this after instantiation to decide whether to drive [`tick`](Self::tick).
    pub fn requested_timer(&self) -> Option<u32> {
        self.timer_slot.lock().map(|slot| *slot).unwrap_or(None)
    }

    /// #2f: drive one proactive sweep — the host calls this on the requested
    /// cadence. The control-actor may call `girder:host/ctl` (is-up / restart /
    /// stop) to do scheduled supervision, independent of any failure.
    pub async fn tick(&mut self) -> wasmos_runtime_api::RuntimeResult<()> {
        // tick() -> () — no args, empty return.
        let _ = self
            .instance
            .call_export_handle(&self.tick_handle, &[])
            .await?;
        Ok(())
    }
}

// ── Session 4 helpers: parse wasmos Value returns from the two
//    control-lifecycle export methods that carry structured data.

/// Parse `result<_, string>` return of `init` — Ok arm is empty,
/// Err arm carries a String.
fn parse_init_result(vals: &[wasmos_runtime_api::Value]) -> wasmos_runtime_api::RuntimeResult<()> {
    match vals {
        [wasmos_runtime_api::Value::Result(Ok(_))] => Ok(()),
        [wasmos_runtime_api::Value::Result(Err(payload))] => {
            let msg = match payload.as_deref() {
                Some(wasmos_runtime_api::Value::String(s)) => s.clone(),
                other => format!("unexpected err payload shape: {other:?}"),
            };
            Err(wasmos_runtime_api::RuntimeError::msg(format!(
                "control init failed: {msg}"
            )))
        }
        other => Err(wasmos_runtime_api::RuntimeError::msg(format!(
            "control init: unexpected return shape: {other:?}"
        ))),
    }
}

/// Parse `decision` return of `on-child-exit` — the raw wasmos
/// Value from a `WitEnum` derive lowers to `Value::Enum("restart" |
/// "escalate")`. `WitDecision::from_value` handles the lift.
fn parse_decision(
    vals: &[wasmos_runtime_api::Value],
) -> wasmos_runtime_api::RuntimeResult<crate::control_ctl_wasmos::WitDecision> {
    use wasmos_runtime_api::WitBridge as _;
    match vals {
        [v] => crate::control_ctl_wasmos::WitDecision::from_value(v.clone()),
        other => Err(wasmos_runtime_api::RuntimeError::msg(format!(
            "on-child-exit: expected 1 return value, got {}",
            other.len()
        ))),
    }
}

/// T1 (spike S5): one instantiated **tvm-flavored** turn actor. Identical
/// lifecycle/contract to [`TurnActorInstance`] (init → handle, host-correlated
/// reply, per-turn deadline) — the only difference is the `tvm-actor` world
/// (extra `tvm:memory` imports) and the injected shared substrate.
/// Phase 6.5.e Session E (2026-09-02) — wasmos-native.
pub struct TvmTurnActorInstance {
    instance: wasmos_runtime_api::Instance,
    handle_handle: wasmos_runtime_api::ExportHandle,
    /// Shared PerActorTvmHost for budget-overrun inspection
    /// after each handle() call. Same Arc that lives inside
    /// consumer_state<HostState>.tvm.
    per_actor_tvm: tvm_wasmtime::PerActorTvmHost,
    #[allow(dead_code)]
    cancel: Option<Arc<AtomicBool>>,
}

impl TvmTurnActorInstance {
    #[allow(clippy::too_many_arguments)]
    pub async fn spawn(
        engine: &GirderEngine,
        compiled: &wasmos_runtime_api::CompiledComponent,
        name: &ActorName,
        incarnation: IncarnationId,
        init_args: &[u8],
        limits: ActorLimits,
        routing: RoutingCtx,
        tvm: tvm_wasmtime::SharedTvmHost,
    ) -> wasmos_runtime_api::RuntimeResult<Self> {
        let cancel = routing.cancel.clone();
        let hs = HostState::new(name, incarnation, limits)
            .with_routing(routing)
            .with_tvm(tvm, limits.max_tvm_outstanding_bytes);
        let per_actor_tvm = hs.tvm.clone();

        let mut host_imports = crate::actor_host_wasmos::build_actor_host_imports_composite();
        host_imports = tvm_wasmtime::wasmos_bindings::install_tvm_imports_per_actor_budget(
            host_imports,
            per_actor_tvm.clone(),
        );
        for (iface, handler) in engine.extra_host_imports_snapshot().iter() {
            host_imports = host_imports.register(iface.to_string(), handler.clone());
        }

        let ctx = wasmos_runtime_api::ExecutionContext::default()
            .with_memory_limit(limits.max_memory_bytes as u64)
            .with_host_imports(host_imports)
            .with_consumer_state(hs)
            .with_epoch_callback(Arc::new(crate::actor_host_wasmos::TurnFairness));

        let mut instance = engine.wasmos_runtime.instantiate(compiled, ctx).await?;
        // The `girder:tvm-actor` world exports `init` and
        // `handle` at the WORLD level (not inside a `turn`
        // interface like `girder:actor/turn-actor` does) — see
        // `wit-tvm/world.wit`. Root-level export paths, no `#`
        // prefix.
        let init_handle = instance.get_export("init").await?;
        let handle_handle = instance.get_export("handle").await?;
        let out = instance
            .call_export_handle(
                &init_handle,
                &[wasmos_runtime_api::Value::Bytes(
                    wasmos_runtime_api::Bytes::copy_from_slice(init_args),
                )],
            )
            .await?;
        parse_turn_init_result(&out)?;
        Ok(Self {
            instance,
            handle_handle,
            per_actor_tvm,
            cancel,
        })
    }

    /// One turn (same semantics as [`TurnActorInstance::handle`]).
    pub async fn handle(
        &mut self,
        msg: crate::actor_host_wasmos::Message,
    ) -> wasmos_runtime_api::RuntimeResult<TurnOutcome> {
        use wasmos_runtime_api::WitBridge;
        let arg = msg.to_value();
        let outcome = self
            .instance
            .call_export_handle(&self.handle_handle, &[arg])
            .await;
        // E1: budget-overrun reclassification. Inspect the tvm
        // overrun flag BEFORE returning; if set, promote the
        // outcome to a fatal error the supervisor classifies as
        // ResourceExhausted (via classify_wasmos_failure's
        // `tvm outstanding-bytes budget` string match).
        if self.per_actor_tvm.budget_overrun() {
            self.per_actor_tvm.reset_overrun();
            return Err(wasmos_runtime_api::RuntimeError::msg(
                "tvm outstanding-bytes budget",
            ));
        }
        let out = outcome?;
        parse_handle_result(&out)
    }

    pub fn mem_tripped(&self) -> bool {
        self.instance.memory_limit_tripped()
    }

    /// E1: true if the per-actor tvm budget was breached this turn.
    pub fn tvm_budget_overrun(&self) -> bool {
        self.per_actor_tvm.budget_overrun()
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
/// Phase 6.5.e Session E (2026-09-02) — wasmos-native.
pub struct LoopActorInstance {
    instance: wasmos_runtime_api::Instance,
    run_handle: wasmos_runtime_api::ExportHandle,
    #[allow(dead_code)]
    cancel: Option<Arc<AtomicBool>>,
}

impl LoopActorInstance {
    #[allow(clippy::too_many_arguments)]
    pub async fn spawn(
        engine: &GirderEngine,
        compiled: &wasmos_runtime_api::CompiledComponent,
        name: &ActorName,
        incarnation: IncarnationId,
        init_args: &[u8],
        limits: ActorLimits,
        routing: RoutingCtx,
        loop_rx: tokio::sync::mpsc::Receiver<LoopMsg>,
    ) -> wasmos_runtime_api::RuntimeResult<Self> {
        let cancel = routing.cancel.clone();
        let hs = HostState::new(name, incarnation, limits)
            .with_routing(routing)
            .with_loop_inbox(loop_rx);
        let per_actor_tvm = hs.tvm.clone();

        let mut host_imports = crate::actor_host_wasmos::build_actor_host_imports_composite();
        host_imports = tvm_wasmtime::wasmos_bindings::install_tvm_imports_per_actor_budget(
            host_imports,
            per_actor_tvm,
        );
        for (iface, handler) in engine.extra_host_imports_snapshot().iter() {
            host_imports = host_imports.register(iface.to_string(), handler.clone());
        }

        let ctx = wasmos_runtime_api::ExecutionContext::default()
            .with_memory_limit(limits.max_memory_bytes as u64)
            .with_host_imports(host_imports)
            .with_consumer_state(hs)
            .with_epoch_callback(Arc::new(crate::actor_host_wasmos::LoopLiveness));

        let mut instance = engine.wasmos_runtime.instantiate(compiled, ctx).await?;
        let init_handle = instance
            .get_export("girder:actor/loop-lifecycle@0.1.0#init")
            .await?;
        let run_handle = instance
            .get_export("girder:actor/loop-lifecycle@0.1.0#run")
            .await?;
        let out = instance
            .call_export_handle(
                &init_handle,
                &[wasmos_runtime_api::Value::Bytes(
                    wasmos_runtime_api::Bytes::copy_from_slice(init_args),
                )],
            )
            .await?;
        parse_turn_init_result(&out)?;
        // D2 defence-in-depth: reset turn_slices via the wasmos
        // consumer_state after init. Under the wasmos-native path
        // we can't project consumer_state from outside — but the
        // first tick of run's epoch callback will increment
        // turn_slices from 0 anyway, so init's slice consumption
        // is irrelevant. The reset was cosmetic under the wit-
        // bindgen path; drop it here.
        Ok(Self {
            instance,
            run_handle,
            cancel,
        })
    }

    pub async fn run(&mut self) -> wasmos_runtime_api::RuntimeResult<()> {
        let out = self
            .instance
            .call_export_handle(&self.run_handle, &[])
            .await?;
        // run() -> result<_, actor-error>. Ok arm is fine; Err arm
        // is a graceful actor-error (logged, not fatal).
        match out.as_slice() {
            [wasmos_runtime_api::Value::Result(Ok(_))] => Ok(()),
            [wasmos_runtime_api::Value::Result(Err(payload))] => {
                tracing::warn!("loop actor run() returned actor-error: {payload:?}");
                Ok(())
            }
            other => Err(wasmos_runtime_api::RuntimeError::msg(format!(
                "loop run(): unexpected return shape: {other:?}"
            ))),
        }
    }

    pub fn mem_tripped(&self) -> bool {
        self.instance.memory_limit_tripped()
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
/// Wasmos-error sibling of [`classify_failure`] — used by the
/// wasmos-native actor paths (Session D+E migrations) where the
/// error type is `wasmos_runtime_api::RuntimeError` rather than
/// `wasmtime::Error`. Message-string classification:
/// TurnFairness / cancel / tvm-budget markers get their taxonomy
/// signals from the trap message strings the wasmos EpochCallback
/// returns.
pub fn classify_wasmos_failure(
    err: &wasmos_runtime_api::RuntimeError,
    mem_tripped: bool,
) -> girder_core::FailureClass {
    use girder_core::FailureClass;
    if mem_tripped {
        return FailureClass::ResourceExhausted("linear memory budget".into());
    }
    // Walk the full error source chain — wasmos wraps trap
    // messages under a `runtime-internal error [wasmtime]` layer
    // that hides the actual trap kind (memory OOB, unreachable,
    // etc.) unless we recurse into `.source()`.
    let msg = {
        let mut collected = String::new();
        let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
        while let Some(e) = cur {
            if !collected.is_empty() {
                collected.push_str(" | ");
            }
            collected.push_str(&format!("{e}"));
            cur = e.source();
        }
        collected
    };
    if msg.contains("girder: actor killed") {
        return FailureClass::SupervisorKilled;
    }
    if msg.contains("girder: per-turn deadline")
        || msg.contains("girder: loop-actor liveness deadline")
    {
        return FailureClass::DeadlineExceeded;
    }
    if msg.contains("tvm outstanding-bytes budget") || msg.contains("tvm budget") {
        return FailureClass::ResourceExhausted("tvm outstanding-bytes budget".into());
    }
    // Phase 6.5.e follow-up (2026-09-02): the mem_tripped param
    // now comes from the first-class
    // wasmos_runtime_api::Instance::memory_limit_tripped()
    // signal (via each actor's `.mem_tripped()` accessor), so
    // the earlier rust_oom / handle_alloc_error backtrace
    // pattern-match is retired — the flag above handles all
    // guest languages, not just Rust.
    FailureClass::Trap(msg)
}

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

/// Phase 6.5.e Session F (2026-09-02) — WIT message type
/// re-exports retired; the bindgen `bind::girder::actor::types`
/// module is deleted. Consumers now name the mirror types
/// directly through `crate::actor_host_wasmos::{Message,
/// ActorRef, IncarnationId, Lane}`.
///
/// The `WitMessage` / `WitActorRef` / etc. type aliases are kept
/// for one refresh cycle as forwarders to the mirror types so
/// downstream callers don't need to rename in the same commit.
pub type WitMessage = crate::actor_host_wasmos::Message;
pub type WitActorRef = crate::actor_host_wasmos::ActorRef;
pub type WitIncarnationId = crate::actor_host_wasmos::IncarnationId;
pub type WitLane = crate::actor_host_wasmos::Lane;

/// Convert a core message into the mirror WitBridge-derived
/// message by **moving** its fields (no per-turn deep copy —
/// the actor loop owns the message and hands it over).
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
    crate::actor_host_wasmos::Message {
        source: crate::actor_host_wasmos::ActorRef {
            name: source.name.0,
            incarnation: crate::actor_host_wasmos::IncarnationId {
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
            girder_core::Lane::Request => crate::actor_host_wasmos::Lane::Request,
            girder_core::Lane::Reply => crate::actor_host_wasmos::Lane::Reply,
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

    /// Girder migration Stage 3 (2026-09-24, plan `9f3b8d9a6`) — wasmos-native
    /// module cache. Sibling to [`Self::load_module`] returning a
    /// [`wasmos_runtime_api::CompiledModule`] that `SirActorInstance::spawn`
    /// consumes through `Runtime::instantiate_module`. Reads the .wasm/.wat
    /// file itself (no filesystem detour through wasmtime::Module::from_file).
    ///
    /// Kept as a parallel path to `load_module` until Stages 4+ migrate the
    /// other actor flavors (RawTvm, SharedRawTvm, ImportedRegion). At that
    /// point `load_module` retires and this becomes the single path.
    pub fn load_module_wasmos(
        &self,
        path: &str,
    ) -> wasmtime::Result<wasmos_runtime_api::CompiledModule> {
        // wasmos runtime shares the tuned engine (Stage 1), so a
        // compiled module composes with instances produced through
        // the same runtime.
        let bytes = std::fs::read(path)
            .map_err(|e| wasmtime::Error::msg(format!("read {path}: {e}")))?;
        // wat feature: transparently transcode .wat → .wasm.
        let wasm_bytes: bytes::Bytes = if path.ends_with(".wat") {
            wat::parse_bytes(&bytes)
                .map_err(|e| wasmtime::Error::msg(format!("wat parse {path}: {e}")))?
                .into_owned()
                .into()
        } else {
            bytes.into()
        };
        let source = wasmos_runtime_api::ComponentSource::Bytes {
            bytes: wasm_bytes,
            name: Some(path.to_string()),
        };
        futures::executor::block_on(
            self.wasmos_runtime
                .compile_module(source, wasmos_runtime_api::CompileOptions::default()),
        )
        .map_err(|e| wasmtime::Error::msg(format!("compile_module {path}: {e}")))
    }

    /// Create a Shared Immutable Region (§13.3 lifecycle: allocate → fill →
    /// seal). The dataset is copied **once**, host-side, before any consumer
    /// instance exists; thereafter SIR actors read it in place (zero per-actor
    /// copy). `SharedMemory` is internally Arc-backed — clones share the bytes.
    ///
    /// Girder migration Stage 2 (2026-09-24, plan `9f3b8d9a6`): allocates
    /// via `wasmos_runtime_api::Runtime::create_shared_memory` and fills via
    /// `SharedMemory::write` — retires the `#[allow(unsafe_code)]` block that
    /// used to do a raw-pointer `copy_nonoverlapping`. The wasmos runtime
    /// shares girder's tuned engine (Stage 1), so the resulting SharedMemory
    /// composes with SIR actor instances produced through the same runtime.
    pub fn create_region(&self, data: &[u8]) -> wasmtime::Result<SharedRegion> {
        let pages = data.len().div_ceil(WASM_PAGE_SIZE).max(1) as u32;
        let descriptor = wasmos_runtime_api::SharedMemoryDescriptor::new(pages, pages);
        // wasmos `Runtime::create_shared_memory` is `async` by trait
        // uniformity but the v48 adapter's body is synchronous
        // internally (`wasmtime::SharedMemory::new` + wrap). `block_on`
        // completes on first poll; no tokio runtime needed.
        let mem = futures::executor::block_on(
            self.wasmos_runtime.create_shared_memory(descriptor),
        )
        .map_err(|e| wasmtime::Error::msg(format!("create_shared_memory: {e}")))?;
        mem.write(0, data)
            .map_err(|e| wasmtime::Error::msg(format!("shared_memory write: {e}")))?;
        Ok(SharedRegion {
            mem,
            len: data.len(),
        })
    }
}

const WASM_PAGE_SIZE: usize = 64 * 1024;

/// A sealed, host-owned shared **immutable** region (§13.3). Cloning shares
/// the same bytes (Arc-backed). Immutability is a trust-boundary convention —
/// the engine cannot mark linear memory read-only (§13.3 limitation 1) — but a
/// rogue write is *confined*: Wasm memory isolation keeps it within this
/// region; it can never reach host memory or another actor's private memory.
///
/// Stage 2 migration: `mem` is now `wasmos_runtime_api::SharedMemory` (was
/// `wasmtime::SharedMemory`). The Arc-backed sharing semantic is preserved
/// via `SharedMemory::clone_handle` — the manual `Clone` impl below.
pub struct SharedRegion {
    mem: wasmos_runtime_api::SharedMemory,
    len: usize,
}

impl Clone for SharedRegion {
    fn clone(&self) -> Self {
        Self {
            mem: self.mem.clone_handle(),
            len: self.len,
        }
    }
}

impl SharedRegion {
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Girder migration Stage 3 (2026-09-24) — `EpochCallback` impl mirroring the
/// per-turn fairness closure that used to live inline in `SirActorInstance::spawn`.
/// Consumer-state slot is `HostState`; the callback reads `routing.cancel` for
/// forceful kill (Runtime::kill_actor) and `turn_slices` / `max_turn_slices`
/// for the §7.4 fairness cadence.
struct SirTurnFairnessCallback;

impl wasmos_runtime_api::EpochCallback for SirTurnFairnessCallback {
    fn on_tick(
        &self,
        state: Option<&mut (dyn std::any::Any + Send)>,
    ) -> wasmos_runtime_api::RuntimeResult<wasmos_runtime_api::EpochDecision> {
        let hs = state
            .and_then(|s| s.downcast_mut::<HostState>())
            .ok_or_else(|| {
                wasmos_runtime_api::RuntimeError::msg(
                    "SirTurnFairnessCallback: no HostState in consumer_state",
                )
            })?;
        // Forceful kill (Runtime::kill_actor): trap the in-flight turn.
        if hs
            .routing
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::SeqCst))
        {
            return Ok(wasmos_runtime_api::EpochDecision::Trap(
                "girder: actor killed".to_string(),
            ));
        }
        hs.turn_slices += 1;
        if hs.turn_slices <= hs.max_turn_slices {
            Ok(wasmos_runtime_api::EpochDecision::YieldAndUpdate(EPOCH_SLICE))
        } else {
            Ok(wasmos_runtime_api::EpochDecision::Trap(
                "per-turn deadline exceeded".to_string(),
            ))
        }
    }
}

/// One core-module SIR actor bound to a wasmos-native `ModuleInstance`,
/// importing the shared region as its only linear memory (S1 ABI:
/// `handle(i64,i64)->i64`).
///
/// Stage 3 migration: `store: Store<HostState>` retired for
/// `wasmos_runtime_api::ModuleInstance` + `consumer_state<HostState>()`;
/// `wasmtime::TypedFunc` retired for `wasmos_runtime_api::TypedFunctionHandle`.
pub struct SirActorInstance {
    instance: wasmos_runtime_api::ModuleInstance,
    handle: wasmos_runtime_api::TypedFunctionHandle<(i64, i64), i64>,
}

impl SirActorInstance {
    pub async fn spawn(
        engine: &GirderEngine,
        module: &wasmos_runtime_api::CompiledModule,
        region: &SharedRegion,
        name: &ActorName,
        incarnation: IncarnationId,
        limits: ActorLimits,
    ) -> wasmtime::Result<Self> {
        let host_state = HostState::new(name, incarnation, limits);
        let mut ctx = wasmos_runtime_api::ExecutionContext::new()
            .with_consumer_state(host_state)
            .with_shared_memory_import("girder:sir", "region", region.mem.clone_handle());
        if engine.preempt {
            ctx = ctx.with_epoch_callback(Arc::new(SirTurnFairnessCallback));
        }
        // Per-actor memory cap: girder's ActorLimits.max_memory_bytes
        // used to be enforced by an inline wasmtime::ResourceLimiter on
        // the per-actor Store. Under wasmos, ExecutionLimits.memory_bytes
        // performs the same enforcement.
        if limits.max_memory_bytes > 0 {
            ctx.limits.memory_bytes = Some(limits.max_memory_bytes as u64);
        }

        let mut instance = engine
            .wasmos_runtime
            .instantiate_module(module, ctx)
            .await
            .map_err(|e| wasmtime::Error::msg(format!("SirActor instantiate_module: {e}")))?;
        let handle = instance
            .get_typed_function::<(i64, i64), i64>("handle")
            .await
            .map_err(|e| wasmtime::Error::msg(format!("SirActor get_typed_function: {e}")))?;
        Ok(Self { instance, handle })
    }

    /// One turn (S1 ABI): reduce `count` u64s at byte `offset` of the shared
    /// region, in place — no per-actor copy of the dataset.
    pub async fn handle(&mut self, offset: u64, count: u64) -> wasmtime::Result<u64> {
        if let Some(any) = self.instance.consumer_state_mut() {
            if let Some(hs) = any.downcast_mut::<HostState>() {
                hs.turn_slices = 0;
            }
        }
        let r: i64 = self
            .handle
            .call(&mut self.instance, (offset as i64, count as i64))
            .await
            .map_err(|e| wasmtime::Error::msg(format!("SirActor handle: {e}")))?;
        Ok(r as u64)
    }

    /// Whether a memory growth was denied this turn (§13.2). Reads
    /// Set to `true` when the wasmos v48 adapter's ResourceLimiter
    /// vetoed a `memory.grow` against
    /// `ExecutionContext::limits.memory_bytes`. The SIR ABI's
    /// *primary* memory is the host-provided, fixed-size shared
    /// region — it cannot grow — but a SIR module may also declare
    /// a *private* growable memory (multi-memory is enabled).
    /// Girder classifies a trap with this flag set as
    /// `ResourceExhausted` instead of a plain `Trap` (§8.4 / B2).
    ///
    /// Stage 2+3 (2026-09-24) added
    /// `ModuleInstance::memory_limit_tripped` to the wasmos API +
    /// implemented it in the wasmtime v48 adapter — routes through
    /// there now.
    pub fn mem_tripped(&self) -> bool {
        self.instance.memory_limit_tripped()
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
///
/// **§23 escape hatch (ADR-0029) — girder migration Stage 5 Path B.**
/// Stays on raw wasmtime intentionally: the tvm-wasm raw-imports fast path
/// (`add_raw_imports_per_actor_projected::<RawTvmState>`) has no
/// `ExecutionContext`-shaped install helper yet. Consciously off the portable
/// wasmos path per §23 policy — the seam that closes the loop would be a
/// tvm-wasm `add_raw_imports_per_actor_via_execution_context`; when that
/// lands (Path A), Stage 5 flips this actor onto `Runtime::instantiate_module`
/// like SIR did in Stage 3. See `docs/design/wasmos-api-redesign/
/// girder-migration-plan.md` Stage 5.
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
///
/// **§23 escape hatch (ADR-0029) — girder migration Stage 5 Path B.**
/// Same rationale as [`RawTvmActorInstance`]: the shared-substrate raw
/// imports (`add_raw_shared`) currently install through
/// `wasmtime::Linker` directly; when tvm-wasm gains an
/// `ExecutionContext`-shaped install helper (Path A), Stage 5 flips this
/// actor onto `Runtime::instantiate_module` too.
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
///
/// **§23 escape hatch (ADR-0029) — girder migration Stage 5 Path B.**
/// The `tvm_wasmtime::prelude::ImportedRegion` primitive constructs its
/// wasmtime `Memory` directly inside the store via
/// `ImportedRegion::new(&mut cx, ...)`; there is no wasmos-native
/// equivalent yet. Consciously off the portable path per §23 policy —
/// Stage 5 flips this actor when tvm-wasm exposes an
/// `ExecutionContext`-shaped `ImportedRegion` builder.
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
