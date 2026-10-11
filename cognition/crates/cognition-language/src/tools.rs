//! §19 tool-call dispatch — a registry + trait for
//! model-invoked tools.
//!
//! When a `Session::generate` stream emits a
//! `GenerationEvent::ToolCall`, the caller (or a dispatcher
//! wrapping the caller) looks up the tool by name, invokes its
//! handler with the model's arguments, and packages the result
//! as a `ToolResult` that feeds back into the next generation
//! turn.
//!
//! # Layering
//!
//! ```text
//!   Model → ToolCallEvent
//!               │
//!               ▼
//!   ToolDispatcher.dispatch(event)
//!               │
//!               ▼
//!   ToolRegistry.lookup(name) → &dyn ToolHandler
//!               │
//!               ▼
//!   handler.handle(args) → Result<payload>
//!               │
//!               ▼
//!         ToolResult { name, payload, media_type }
//! ```
//!
//! The dispatcher lives at the language layer per §60 AD-8 —
//! chat semantics (including tool invocation) sit above the
//! engine SPI. Handlers themselves are host code (in WasmOS,
//! they map naturally onto capability-secured components per
//! §19).
//!
//! # What's here
//!
//! - `ToolHandler` — the tool-implementer trait.
//! - `ToolRegistry` — name → handler map.
//! - `ToolDispatcher` — bind registry + call site; produces
//!   a `ToolResult` from a `ToolCallEvent`.
//! - `ClosureHandler` — convenience adapter wrapping a plain
//!   Rust `FnMut(&[u8]) -> Result<Vec<u8>>` closure so callers
//!   don't have to hand-implement `ToolHandler` for every tool.
//!
//! # Not here
//!
//! - Full agentic loop (dispatch → new generate → dispatch → ...).
//!   That's a small orchestrator on top of this + `Session`.
//!   Lands with the follow-on batch that ships an `AgentLoop`
//!   convenience.
//! - Tool authorization policy — the dispatcher's `dispatch`
//!   surface is the enforcement point. WasmOS integration
//!   plugs a policy layer between lookup and handler
//!   invocation; that's per-host wiring not framework code.

use std::collections::BTreeMap;

use thiserror::Error;

use cognition_llm::{ToolCallEvent, ToolResult};

/// A tool implementation. Takes the model's serialized
/// arguments and produces a serialized result payload.
///
/// Implementations must be pure with respect to observable
/// state — no mutation of `self` — because a `ToolRegistry`
/// hands out `&dyn ToolHandler`. Handlers that need
/// interior mutability use `Mutex` / `RwLock` internally.
///
/// `Debug` supertrait keeps error surfaces useful (a
/// `ToolError::NoHandler { name }` prints the missing name;
/// production error paths that inspect the registry also want
/// to Debug-print handlers).
pub trait ToolHandler: Send + Sync + std::fmt::Debug {
    /// Return the media type the produced payload uses. The
    /// dispatcher stamps this onto the returned `ToolResult`.
    /// Defaults to `application/json`; handlers producing other
    /// shapes (text/plain, application/cbor, ...) override.
    fn payload_media_type(&self) -> &str {
        "application/json"
    }

    /// Run the tool. `args` is the raw bytes the model sent —
    /// typically JSON matching the schema the tool advertised
    /// on its declaration side.
    fn handle(&self, args: &[u8]) -> Result<Vec<u8>, ToolError>;
}

/// A convenience adapter that turns a plain closure into a
/// `ToolHandler`. Media type is fixed at construction (defaults
/// to `application/json`).
pub struct ClosureHandler<F> {
    media_type: String,
    f: F,
}

impl<F> ClosureHandler<F>
where
    F: Fn(&[u8]) -> Result<Vec<u8>, ToolError> + Send + Sync,
{
    pub fn new(f: F) -> Self {
        Self {
            media_type: "application/json".into(),
            f,
        }
    }

    pub fn with_media_type(mut self, media_type: impl Into<String>) -> Self {
        self.media_type = media_type.into();
        self
    }
}

impl<F> std::fmt::Debug for ClosureHandler<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClosureHandler")
            .field("media_type", &self.media_type)
            .field("f", &"<closure>")
            .finish()
    }
}

impl<F> ToolHandler for ClosureHandler<F>
where
    F: Fn(&[u8]) -> Result<Vec<u8>, ToolError> + Send + Sync,
{
    fn payload_media_type(&self) -> &str {
        &self.media_type
    }

    fn handle(&self, args: &[u8]) -> Result<Vec<u8>, ToolError> {
        (self.f)(args)
    }
}

/// A registry of tools keyed by name. `BTreeMap` for
/// deterministic iteration (matches the discipline the pipeline
/// spec calls out — cross-run stability is a design commitment).
#[derive(Default, Debug)]
pub struct ToolRegistry {
    handlers: BTreeMap<String, Box<dyn ToolHandler>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a handler under `name`. Silently overwrites an
    /// existing handler with the same name; callers wanting
    /// duplicate-detection check `contains` first.
    pub fn register(&mut self, name: impl Into<String>, handler: Box<dyn ToolHandler>) {
        self.handlers.insert(name.into(), handler);
    }

    pub fn contains(&self, name: &str) -> bool {
        self.handlers.contains_key(name)
    }

    pub fn lookup(&self, name: &str) -> Option<&dyn ToolHandler> {
        self.handlers.get(name).map(|h| h.as_ref())
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.handlers.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.handlers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }
}

/// Binds a `ToolRegistry` to a call site — takes an incoming
/// `ToolCallEvent`, looks up the handler, runs it, and returns
/// the resulting `ToolResult` (or an error naming what went
/// wrong).
///
/// Kept as a separate struct (rather than a free function) so
/// downstream consumers can wrap it: a WasmOS integration
/// implements its own `PolicyDispatcher` that consults a
/// capability policy before delegating to this one.
#[derive(Debug)]
pub struct ToolDispatcher<'a> {
    registry: &'a ToolRegistry,
}

impl<'a> ToolDispatcher<'a> {
    pub fn new(registry: &'a ToolRegistry) -> Self {
        Self { registry }
    }

    /// Dispatch a single tool call. The returned `ToolResult`
    /// is ready to fold back into the next chat turn as a
    /// `Content::ToolResult`.
    pub fn dispatch(&self, event: &ToolCallEvent) -> Result<ToolResult, ToolError> {
        let handler = self
            .registry
            .lookup(&event.name)
            .ok_or_else(|| ToolError::NoHandler {
                name: event.name.clone(),
            })?;
        let payload = handler.handle(&event.arguments)?;
        Ok(ToolResult {
            name: event.name.clone(),
            payload,
            payload_media_type: handler.payload_media_type().into(),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum ToolError {
    #[error("no handler registered for tool '{name}'")]
    NoHandler { name: String },

    #[error("tool '{name}' rejected the arguments: {message}")]
    InvalidArguments { name: String, message: String },

    #[error("tool '{name}' failed during execution: {message}")]
    ExecutionFailed { name: String, message: String },

    #[error("tool '{name}' produced no result")]
    EmptyResult { name: String },

    #[error("tool '{name}' denied by policy: {reason}")]
    PolicyDenied { name: String, reason: String },
}

/// A `ToolDispatcher` wrapped with a per-call policy check —
/// the framework hook §19 calls out for WasmOS integration.
///
/// The policy is a plain `Fn(&ToolCallEvent) -> Result<(), String>`
/// returning `Ok(())` to allow the dispatch or `Err(reason)` to
/// deny it. Common uses:
/// - Capability-scoped WasmOS host: check that the caller's
///   component has been granted access to the requested tool
/// - Rate limiting: reject when the call count exceeds a
///   per-window budget
/// - Sensitive-tool gating: prompt the user before invoking a
///   tool that modifies real state (send-email, write-to-disk)
///
/// Denials surface as [`ToolError::PolicyDenied`] with the
/// policy's reason preserved so callers (and downstream
/// AgentLoop in Continue mode) see actionable context.
///
/// Kept as a wrapper (not a modified `ToolDispatcher`) so
/// callers that don't need policy don't pay for the check.
#[derive(Debug)]
pub struct PolicyDispatcher<'a, P>
where
    P: Fn(&cognition_llm::ToolCallEvent) -> Result<(), String>,
{
    inner: ToolDispatcher<'a>,
    policy: P,
}

impl<'a, P> PolicyDispatcher<'a, P>
where
    P: Fn(&cognition_llm::ToolCallEvent) -> Result<(), String>,
{
    pub fn new(registry: &'a ToolRegistry, policy: P) -> Self {
        Self {
            inner: ToolDispatcher::new(registry),
            policy,
        }
    }

    /// Same shape as [`ToolDispatcher::dispatch`], but consults
    /// the policy first. Denial short-circuits — the handler
    /// never runs.
    pub fn dispatch(
        &self,
        event: &cognition_llm::ToolCallEvent,
    ) -> Result<cognition_llm::ToolResult, ToolError> {
        (self.policy)(event).map_err(|reason| ToolError::PolicyDenied {
            name: event.name.clone(),
            reason,
        })?;
        self.inner.dispatch(event)
    }
}
