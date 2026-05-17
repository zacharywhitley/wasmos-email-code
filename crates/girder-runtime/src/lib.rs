//! Girder runtime (DESIGN.md §16). M0: single-node, turn-based component
//! actors, request/reply via `call`, fire-and-forget via `send`, with
//! stale-reference detection. Parallelism (M1), preemption + supervision
//! (M2), SIR (M3), and Managed capabilities (M4) build on this spine.

#![forbid(unsafe_code)]

mod actor_loop;
mod mailbox;
mod registry;

pub use mailbox::{Envelope, Mailbox, MailboxReceiver};
pub use registry::Registry;

use girder_core::{
    ActorName, ActorRef, CallError, CorrelationId, IncarnationId, Lane, Message, ModuleRef,
    SendError, SpawnSpec,
};
use girder_wasmtime::GirderEngine;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::oneshot;

/// The runtime handle. Cheap to clone; shares one engine + registry.
#[derive(Clone)]
pub struct Runtime {
    engine: GirderEngine,
    registry: Arc<Registry>,
    next_incarnation: Arc<AtomicU64>,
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
        })
    }

    fn fresh_incarnation(&self) -> IncarnationId {
        // M0: a monotonic counter is sufficient (deterministic, unique).
        // Random / UUIDv7 (§5.2) is a later concern.
        IncarnationId(self.next_incarnation.fetch_add(1, Ordering::Relaxed) as u128)
    }

    /// Spawn a turn-based component actor (M0 supports that flavor/mode only).
    pub fn spawn(&self, spec: SpawnSpec) -> wasmtime::Result<ActorRef> {
        let component = match &spec.module {
            ModuleRef::Path(p) => self.engine.load_component(p)?,
            ModuleRef::CompiledId(_) => {
                return Err(wasmtime::Error::msg("CompiledId not supported in M0"))
            }
        };
        let incarnation = self.fresh_incarnation();
        let (mailbox, rx) = Mailbox::new(spec.budgets.mailbox_capacity as usize);
        self.registry
            .register(spec.name.clone(), incarnation, mailbox);

        tokio::spawn(actor_loop::run_turn_actor(
            self.engine.clone(),
            component,
            spec.name.clone(),
            incarnation,
            spec.init_args.clone(),
            rx,
        ));

        Ok(ActorRef {
            name: spec.name,
            incarnation,
        })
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
