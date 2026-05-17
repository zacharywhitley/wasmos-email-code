//! Girder runtime (DESIGN.md §16). M0: single-node, turn-based component
//! actors, request/reply via `call`, fire-and-forget via `send`, with
//! stale-reference detection. Parallelism (M1), preemption + supervision
//! (M2), SIR (M3), and Managed capabilities (M4) build on this spine.

#![forbid(unsafe_code)]

mod actor_loop;
mod mailbox;
mod registry;
mod sir;
mod supervisor;

pub use mailbox::{Envelope, Mailbox, MailboxReceiver};
pub use registry::Registry;

use girder_core::{
    ActorName, ActorRef, CallError, CorrelationId, IncarnationId, Lane, Message, ModuleRef,
    MonitorEvent, SendError, SharedRegionId, SpawnSpec,
};
use girder_wasmtime::{ActorLimits, CapTable, GirderEngine, SharedRegion};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, oneshot};

/// The runtime handle. Cheap to clone; shares one engine + registry.
#[derive(Clone)]
pub struct Runtime {
    engine: GirderEngine,
    registry: Arc<Registry>,
    next_incarnation: Arc<AtomicU64>,
    monitors: Arc<Mutex<HashMap<ActorName, broadcast::Sender<MonitorEvent>>>>,
    regions: Arc<Mutex<HashMap<u64, SharedRegion>>>,
    next_region: Arc<AtomicU64>,
    cap_mode: girder_core::CapabilityMode,
    /// Full Managed model (§9.2/§9.3): one host capability table per runtime,
    /// shared into every actor so delegation crosses actors and revocation is
    /// global.
    cap_table: Arc<Mutex<CapTable>>,
    /// Sink for guest-initiated `call`s (§9); serviced by the router task.
    router_tx: girder_wasmtime::RouteTx,
}

impl Runtime {
    /// Default: `Unmanaged` capabilities (the MVP critical path, §9.1 — zero
    /// host capability code).
    pub fn new() -> wasmtime::Result<Self> {
        Self::with_engine(GirderEngine::new()?, girder_core::CapabilityMode::Unmanaged)
    }

    /// Opt-in `Managed` capabilities (§9): guest-initiated `call` is enforced
    /// against per-actor grants. Same actor source/binaries as `Unmanaged`.
    pub fn new_managed() -> wasmtime::Result<Self> {
        Self::with_engine(GirderEngine::new()?, girder_core::CapabilityMode::Managed)
    }

    /// Preemption OFF — exists only to *demonstrate* the worker starvation
    /// that §7.4 prevents (see `examples/fairness`). Never use in production.
    pub fn new_cooperative() -> wasmtime::Result<Self> {
        Self::with_engine(
            GirderEngine::build(false)?,
            girder_core::CapabilityMode::Unmanaged,
        )
    }

    fn with_engine(
        engine: GirderEngine,
        cap_mode: girder_core::CapabilityMode,
    ) -> wasmtime::Result<Self> {
        let (router_tx, router_rx) = tokio::sync::mpsc::unbounded_channel();
        let registry = Arc::new(Registry::default());
        // One router task per runtime: services guest `call`s via the
        // registry, one spawned sub-task per request so a slow callee never
        // stalls routing.
        tokio::spawn(router_task(registry.clone(), router_rx));
        Ok(Self {
            engine,
            registry,
            next_incarnation: Arc::new(AtomicU64::new(1)),
            monitors: Arc::new(Mutex::new(HashMap::new())),
            regions: Arc::new(Mutex::new(HashMap::new())),
            next_region: Arc::new(AtomicU64::new(1)),
            cap_mode,
            cap_table: Arc::new(Mutex::new(CapTable::default())),
            router_tx,
        })
    }

    /// Create a Shared Immutable Region from a dataset (§13.3): the bytes are
    /// copied **once** here; SIR actors then read them in place (zero
    /// per-actor copy). The region lives until the runtime is dropped.
    pub fn create_region(&self, data: &[u8]) -> wasmtime::Result<SharedRegionId> {
        let region = self.engine.create_region(data)?;
        let id = self.next_region.fetch_add(1, Ordering::Relaxed);
        self.regions.lock().unwrap().insert(id, region);
        Ok(SharedRegionId(id))
    }

    /// Spawn a trusted **core-module SIR actor** (§13.3) bound to `region`.
    /// Uniform on the call side: `call(name, _, payload)` where payload is
    /// 16 bytes `(offset_le_u64, count_le_u64)` and the reply is 8 bytes.
    /// M3-minimal: no supervisor/restart for SIR actors (trusted compute).
    pub fn spawn_sir(
        &self,
        name: ActorName,
        wat_path: &str,
        region: SharedRegionId,
        budgets: girder_core::Budgets,
    ) -> wasmtime::Result<ActorRef> {
        let module = self.engine.load_module(wat_path)?;
        let region = self
            .regions
            .lock()
            .unwrap()
            .get(&region.0)
            .cloned()
            .ok_or_else(|| wasmtime::Error::msg("unknown SharedRegionId"))?;
        let incarnation = self.fresh_incarnation();
        let (mailbox, rx) = Mailbox::new(budgets.mailbox_capacity as usize);
        self.registry.register(name.clone(), incarnation, mailbox);
        let limits = ActorLimits {
            max_memory_bytes: budgets.max_linear_memory_bytes as usize,
            max_turn_slices: budgets.max_turn_slices,
        };
        tokio::spawn(sir::run_sir_incarnation(
            self.engine.clone(),
            module,
            region,
            name.clone(),
            incarnation,
            limits,
            rx,
        ));
        Ok(ActorRef { name, incarnation })
    }

    fn fresh_incarnation(&self) -> IncarnationId {
        // M0: a monotonic counter is sufficient (deterministic, unique).
        // Random / UUIDv7 (§5.2) is a later concern.
        IncarnationId(self.next_incarnation.fetch_add(1, Ordering::Relaxed) as u128)
    }

    /// Spawn a turn-based component actor under `ONE_FOR_ONE` supervision
    /// (§8). The component is compiled/cached and load errors surface here
    /// (fail-fast); subsequent restarts reuse the persisted `SpawnSpec`.
    pub fn spawn(&self, spec: SpawnSpec) -> wasmtime::Result<ActorRef> {
        let component = match &spec.module {
            ModuleRef::Path(p) => self.engine.load_component(p)?,
            ModuleRef::CompiledId(_) => {
                return Err(wasmtime::Error::msg("CompiledId not supported yet"))
            }
        };
        let incarnation = self.fresh_incarnation();
        let (mailbox, rx) = Mailbox::new(spec.budgets.mailbox_capacity as usize);
        self.registry
            .register(spec.name.clone(), incarnation, mailbox);

        let (mon_tx, _) = broadcast::channel(64);
        self.monitors
            .lock()
            .unwrap()
            .insert(spec.name.clone(), mon_tx.clone());

        // Full Managed model (§9): materialize each `call:<target>` grant as a
        // root capability owned by this actor's name. Name-scoped, so it
        // remains valid across restarts (same name) without re-minting.
        let my_caps: Vec<u64> = if self.cap_mode == girder_core::CapabilityMode::Managed {
            let mut t = self.cap_table.lock().unwrap();
            spec.capability_grants
                .iter()
                .filter_map(|g| {
                    g.kind
                        .strip_prefix("call:")
                        .map(|target| t.mint_root(target, &spec.name.0))
                })
                .collect()
        } else {
            Vec::new()
        };

        let name = spec.name.clone();
        tokio::spawn(supervisor::supervise(
            self.engine.clone(),
            component,
            spec,
            self.registry.clone(),
            self.next_incarnation.clone(),
            mon_tx,
            self.cap_mode,
            self.router_tx.clone(),
            self.cap_table.clone(),
            my_caps,
            incarnation,
            rx,
        ));

        Ok(ActorRef { name, incarnation })
    }

    /// Subscribe to an actor's supervision events (`Restarted`/`Down`, §5.3,
    /// §8). Subscribe right after `spawn` to avoid missing early events.
    pub fn monitor(&self, name: &ActorName) -> Option<broadcast::Receiver<MonitorEvent>> {
        self.monitors
            .lock()
            .unwrap()
            .get(name)
            .map(|t| t.subscribe())
    }

    /// Current live reference for a name (§5.2).
    pub fn actor_ref(&self, name: &ActorName) -> Option<ActorRef> {
        self.registry.current_ref(name)
    }

    fn synthetic_source() -> ActorRef {
        ActorRef {
            name: ActorName::new("<runtime>"),
            incarnation: IncarnationId(0),
        }
    }

    fn build_message(
        &self,
        destination: ActorName,
        correlation: Option<CorrelationId>,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Message {
        Message {
            source: Self::synthetic_source(),
            destination,
            correlation,
            message_type: message_type.to_string(),
            payload,
            metadata: Vec::new(),
            timestamp_nanos: 0, // host clock arrives with observability (§14)
            lane: Lane::Request,
        }
    }

    /// Request/reply. Host-correlated; resolves when the actor returns its
    /// reply bytes.
    pub async fn call(
        &self,
        name: &ActorName,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, CallError> {
        let outbox = self.registry.outbox(name).map_err(map_send)?;
        let (reply_tx, rx) = oneshot::channel();
        let env = Envelope {
            message: self.build_message(
                name.clone(),
                Some(CorrelationId(0)),
                message_type,
                payload,
            ),
            reply: Some(reply_tx),
        };
        mailbox::send_envelope(&outbox, env).map_err(map_send)?;
        rx.await.map_err(|_| CallError::Cancelled)?
    }

    /// Request/reply via a captured reference; a stale ref is rejected (§5.3).
    pub async fn call_ref(
        &self,
        actor: &ActorRef,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, CallError> {
        let outbox = self.registry.outbox_for_ref(actor).map_err(map_send)?;
        let (reply_tx, rx) = oneshot::channel();
        let env = Envelope {
            message: self.build_message(
                actor.name.clone(),
                Some(CorrelationId(0)),
                message_type,
                payload,
            ),
            reply: Some(reply_tx),
        };
        mailbox::send_envelope(&outbox, env).map_err(map_send)?;
        rx.await.map_err(|_| CallError::Cancelled)?
    }

    /// Fire-and-forget on the request lane (§6.5), non-blocking.
    pub fn send(
        &self,
        name: &ActorName,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Result<(), SendError> {
        let outbox = self.registry.outbox(name)?;
        let env = Envelope {
            message: self.build_message(name.clone(), None, message_type, payload),
            reply: None,
        };
        mailbox::send_envelope(&outbox, env)
    }
}

fn map_send(e: SendError) -> CallError {
    match e {
        SendError::MailboxFull => CallError::MailboxFull,
        SendError::NoSuchActor => CallError::NoSuchActor,
        SendError::StaleReference => CallError::StaleReference,
    }
}

/// Services guest-initiated `call`s (§9). One sub-task per request so a slow
/// callee never stalls routing. Capability enforcement already happened
/// host-side (`HostState::call`) before the request reached this point.
async fn router_task(
    registry: Arc<Registry>,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<girder_wasmtime::RouteRequest>,
) {
    use girder_wasmtime::RouteFail;
    while let Some(req) = rx.recv().await {
        let registry = registry.clone();
        tokio::spawn(async move {
            let (rtx, rrx) = oneshot::channel();
            let to = ActorName::new(req.to);
            let env = Envelope {
                message: Message {
                    source: ActorRef {
                        name: ActorName::new("<guest-call>"),
                        incarnation: IncarnationId(0),
                    },
                    destination: to.clone(),
                    correlation: Some(CorrelationId(0)),
                    message_type: req.message_type,
                    payload: req.payload,
                    metadata: Vec::new(),
                    timestamp_nanos: 0,
                    lane: Lane::Request,
                },
                reply: Some(rtx),
            };
            let outcome = match registry.outbox(&to) {
                Err(_) => Err(RouteFail::NoSuchActor),
                Ok(outbox) => match mailbox::send_envelope(&outbox, env) {
                    Err(SendError::MailboxFull) => Err(RouteFail::MailboxFull),
                    Err(_) => Err(RouteFail::NoSuchActor),
                    Ok(()) => match rrx.await {
                        Ok(Ok(bytes)) => Ok(bytes),
                        Ok(Err(ce)) => Err(RouteFail::CalleeFailed(format!("{ce}"))),
                        Err(_) => Err(RouteFail::Cancelled),
                    },
                },
            };
            let _ = req.reply.send(outcome);
        });
    }
}
