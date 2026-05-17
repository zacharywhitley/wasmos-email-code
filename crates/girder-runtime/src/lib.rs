//! Girder runtime (DESIGN.md §16). M0: single-node, turn-based component
//! actors, request/reply via `call`, fire-and-forget via `send`, with
//! stale-reference detection. Parallelism (M1), preemption + supervision
//! (M2), SIR (M3), and Managed capabilities (M4) build on this spine.

#![forbid(unsafe_code)]

mod actor_loop;
mod mailbox;
mod registry;
mod supervisor;

pub use mailbox::{Envelope, Mailbox, MailboxReceiver};
pub use registry::Registry;

use girder_core::{
    ActorName, ActorRef, CallError, CorrelationId, IncarnationId, Lane, Message, ModuleRef,
    MonitorEvent, SendError, SpawnSpec,
};
use girder_wasmtime::GirderEngine;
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
}

impl Runtime {
    pub fn new() -> wasmtime::Result<Self> {
        Self::with_engine(GirderEngine::new()?)
    }

    /// Preemption OFF — exists only to *demonstrate* the worker starvation
    /// that §7.4 prevents (see `examples/fairness`). Never use in production.
    pub fn new_cooperative() -> wasmtime::Result<Self> {
        Self::with_engine(GirderEngine::build(false)?)
    }

    fn with_engine(engine: GirderEngine) -> wasmtime::Result<Self> {
        Ok(Self {
            engine,
            registry: Arc::new(Registry::default()),
            next_incarnation: Arc::new(AtomicU64::new(1)),
            monitors: Arc::new(Mutex::new(HashMap::new())),
        })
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

        let name = spec.name.clone();
        tokio::spawn(supervisor::supervise(
            self.engine.clone(),
            component,
            spec,
            self.registry.clone(),
            self.next_incarnation.clone(),
            mon_tx,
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
        let (tx, rx) = oneshot::channel();
        let env = Envelope {
            message: self.build_message(
                name.clone(),
                Some(CorrelationId(0)),
                message_type,
                payload,
            ),
            reply: Some(tx),
        };
        send_via(self.registry.with_mailbox(name, |mb| mb.try_send(env)))?;
        rx.await.map_err(|_| CallError::Cancelled)?
    }

    /// Request/reply via a captured reference; a stale ref is rejected (§5.3).
    pub async fn call_ref(
        &self,
        actor: &ActorRef,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, CallError> {
        let (tx, rx) = oneshot::channel();
        let env = Envelope {
            message: self.build_message(
                actor.name.clone(),
                Some(CorrelationId(0)),
                message_type,
                payload,
            ),
            reply: Some(tx),
        };
        send_via(self.registry.with_mailbox_ref(actor, |mb| mb.try_send(env)))?;
        rx.await.map_err(|_| CallError::Cancelled)?
    }

    /// Fire-and-forget on the request lane (§6.5), non-blocking.
    pub fn send(
        &self,
        name: &ActorName,
        message_type: &str,
        payload: Vec<u8>,
    ) -> Result<(), SendError> {
        let env = Envelope {
            message: self.build_message(name.clone(), None, message_type, payload),
            reply: None,
        };
        self.registry.with_mailbox(name, |mb| mb.try_send(env))?
    }
}

/// Flatten "resolve (outer) + try_send (inner)" `SendError`s into `CallError`.
fn send_via(r: Result<Result<(), SendError>, SendError>) -> Result<(), CallError> {
    let inner = r.map_err(map_send)?;
    inner.map_err(map_send)
}

fn map_send(e: SendError) -> CallError {
    match e {
        SendError::MailboxFull => CallError::MailboxFull,
        SendError::NoSuchActor => CallError::NoSuchActor,
        SendError::StaleReference => CallError::StaleReference,
    }
}
