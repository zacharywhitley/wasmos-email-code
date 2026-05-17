//! Wasmtime 44 integration (DESIGN.md §10).
//!
//! M0: Engine/Config (§10.4), component instantiation, the generated host
//! import surface (S0 `host` interface), and the turn-based drive
//! (`init` + `handle`). Host imports are M0 stubs — the echo fixture's
//! `handle` calls none of them; real impls land with messaging (M1+).

#![forbid(unsafe_code)]

use girder_core::{ActorName, IncarnationId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};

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

use bind::girder::actor::types as wit;

/// Per-store host state. M0: just identity (for `self-ref`) + a tracing label.
pub struct HostState {
    pub self_ref: wit::ActorRef,
}

impl HostState {
    pub fn new(name: &ActorName, incarnation: IncarnationId) -> Self {
        Self {
            self_ref: wit::ActorRef {
                name: name.0.clone(),
                incarnation: wit::IncarnationId {
                    hi: (incarnation.0 >> 64) as u64,
                    lo: incarnation.0 as u64,
                },
            },
        }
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

    async fn call(
        &mut self,
        _to: String,
        _message_type: String,
        _payload: Vec<u8>,
    ) -> Result<Vec<u8>, wit::CallError> {
        Err(wit::CallError::NoSuchActor)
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

    async fn recv(&mut self) -> wit::Message {
        // Turn-actors never call recv; loop-actors get a real impl in M2.
        unreachable!("recv is loop-actor only (M2)")
    }

    async fn reply(
        &mut self,
        _correlation: u64,
        _payload: Vec<u8>,
    ) -> Result<(), wit::SendError> {
        Err(wit::SendError::NoSuchActor)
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

#[derive(Clone)]
pub struct GirderEngine {
    engine: Engine,
    /// Compile-once cache (§10.4): `Component` is `Send + Sync` and cheap to
    /// clone; spawning N actors from one module must not recompile N times.
    components: Arc<Mutex<HashMap<String, Component>>>,
    /// Whether §7.4 epoch preemption is active. `false` only for the fairness
    /// demonstration (the cooperative-starvation counterfactual).
    preempt: bool,
}

impl GirderEngine {
    /// Production constructor: §7.4 epoch preemption ON.
    pub fn new() -> wasmtime::Result<Self> {
        Self::build(true)
    }

    /// Build with preemption optionally disabled. `preempt = false` exists to
    /// *demonstrate* the starvation it prevents (see `examples/fairness`);
    /// never use it in production.
    pub fn build(preempt: bool) -> wasmtime::Result<Self> {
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
        // M1 (§10.4): tuned pooling allocator so spawn is cheap and thousands
        // of instances fit. `total_stacks` matters specifically because async
        // fibers draw from the stack pool. Generous limits; real values come
        // from the §17 benchmark.
        let mut pool = wasmtime::PoolingAllocationConfig::new();
        pool.total_component_instances(10_000);
        pool.total_core_instances(10_000);
        pool.total_memories(10_000);
        pool.total_tables(10_000);
        pool.total_stacks(10_000);
        pool.max_component_instance_size(1 << 20);
        pool.max_core_instance_size(1 << 20);
        pool.max_memory_size(64 << 20);
        pool.table_elements(10_000);
        config.allocation_strategy(wasmtime::InstanceAllocationStrategy::Pooling(pool));
        let engine = Engine::new(&config)?;

        if preempt {
            // Detached epoch heartbeat for the process lifetime (graceful stop
            // is a later refinement; the runtime lives as long as the
            // process). Holds its own `Engine` clone (`Engine: Send + Sync`).
            let engine = engine.clone();
            std::thread::Builder::new()
                .name("girder-epoch".into())
                .spawn(move || loop {
                    std::thread::sleep(EPOCH_PERIOD);
                    engine.increment_epoch();
                })
                .expect("spawn epoch ticker");
        }

        Ok(Self {
            engine,
            components: Arc::new(Mutex::new(HashMap::new())),
            preempt,
        })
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

    fn linker(&self) -> wasmtime::Result<Linker<HostState>> {
        let mut linker = Linker::new(&self.engine);
        bind::girder::actor::host::add_to_linker::<_, wasmtime::component::HasSelf<HostState>>(
            &mut linker,
            |s: &mut HostState| s,
        )?;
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
    pub async fn spawn(
        engine: &GirderEngine,
        component: &Component,
        name: &ActorName,
        incarnation: IncarnationId,
        init_args: &[u8],
    ) -> wasmtime::Result<Self> {
        let linker = engine.linker()?;
        let mut store = Store::new(&engine.engine, HostState::new(name, incarnation));
        // §7.4 reduction model: after EPOCH_SLICE epochs the running guest
        // yields to Tokio and the deadline auto-extends, so a CPU-bound actor
        // cannot monopolize its worker. (Hang → DeadlineExceeded via a hard
        // budget is Stage B.)
        if engine.preempt {
            store.set_epoch_deadline(EPOCH_SLICE);
            store.epoch_deadline_async_yield_and_update(EPOCH_SLICE);
        }
        let bindings =
            bind::TurnActor::instantiate_async(&mut store, component, &linker).await?;
        bindings
            .call_init(&mut store, init_args)
            .await?
            .map_err(|e| wasmtime::Error::msg(format!("init failed: {e:?}")))?;
        Ok(Self { store, bindings })
    }

    /// One turn: call `handle`, return the reply bytes (S0 D2: host owns
    /// correlation; routing the reply is the runtime's job).
    pub async fn handle(&mut self, msg: wit::Message) -> wasmtime::Result<Vec<u8>> {
        self.bindings
            .call_handle(&mut self.store, &msg)
            .await?
            .map_err(|e| wasmtime::Error::msg(format!("handle returned actor-error: {e:?}")))
    }
}

/// Re-export the generated WIT message type so the runtime can build it.
pub use bind::girder::actor::types::{ActorRef as WitActorRef, IncarnationId as WitIncarnationId,
    Lane as WitLane, Message as WitMessage};

/// Convert a core message into the generated WIT message (keeps bindgen-type
/// construction inside this crate; the runtime stays Wasmtime-agnostic).
pub fn wit_message(core: &girder_core::Message) -> WitMessage {
    WitMessage {
        source: WitActorRef {
            name: core.source.name.0.clone(),
            incarnation: WitIncarnationId {
                hi: (core.source.incarnation.0 >> 64) as u64,
                lo: core.source.incarnation.0 as u64,
            },
        },
        destination: core.destination.0.clone(),
        correlation: core.correlation.map(|c| c.0),
        message_type: core.message_type.clone(),
        payload: core.payload.clone(),
        metadata: core.metadata.clone(),
        timestamp: core.timestamp_nanos,
        lane: match core.lane {
            girder_core::Lane::Request => WitLane::Request,
            girder_core::Lane::Reply => WitLane::Reply,
        },
    }
}
