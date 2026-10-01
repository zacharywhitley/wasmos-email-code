//! Portable [`AsyncProviderBackend`] + [`ComposeDynlinkHostCall`]
//! bundle that implements `compose:dynlink/linker@0.1.0` on top of
//! [`wasmos_runtime_api`]. Consumers write their resolver + invoke
//! logic against a small async trait; the bundle plugs into any
//! [`HostImports`] composite and the adapter routes the guest's
//! resource-declaring interface through the resource-aware bridge.
//!
//! The crate names no wasmtime symbol — see the Cargo.toml doc for
//! the design rationale.
//!
//! # The compose:dynlink shape
//!
//! ```text
//! interface linker {
//!     resource instance {
//!         invoke: func(method: string, payload: list<u8>) -> result<list<u8>, error>;
//!     }
//!     resolve-by-id: func(id: string) -> result<instance, error>;
//!     resolve-by-digest: func(d: digest) -> result<instance, error>;
//! }
//! ```
//!
//! Guests import `compose:dynlink/linker@0.1.0`; hosts implement it.
//! Every `resolve-by-*` mints a handle whose `invoke` the guest
//! calls repeatedly until it drops. The `[drop]instance` destructor
//! releases the host-side handle.
//!
//! # Wire mechanics
//!
//! The wasmtime linker dispatches methods on this interface as:
//!
//! - `resolve-by-id` → free function.
//! - `resolve-by-digest` → free function.
//! - `[method]instance.invoke` → method on resource `instance`; the
//!   resource is `args[0]`, `method` and `payload` are `args[1..]`.
//! - `[drop]instance` → routed through wasmos'
//!   [`HostCall::on_resource_drop`], not through `call`.
//!
//! # State model — v1
//!
//! Handles minted by the backend live in a process-wide
//! `Mutex<HashMap<u32, B::Handle>>` inside the
//! [`ComposeDynlinkHostCall`]. This is intentionally simple for the
//! v1 cut: sqlink's compose:dynlink consumers don't rely on per-
//! store isolation of handle IDs today (a rep is opaque to the
//! guest). If a future consumer needs per-store isolation, the
//! natural extension is to store the map inside a
//! `HostCallContext::consumer_state`-projected struct rather than
//! on the [`ComposeDynlinkHostCall`] itself.
//!
//! # Errors
//!
//! Every fallible backend call returns a plain [`DynlinkError`] — a
//! wire-shaped error with a code + message. The bundle lowers those
//! into `result<T, error>` return shapes the guest sees. The
//! `error` variant on the WIT side is opaque bytes today (backend-
//! defined encoding); consumers who want richer error shapes carry
//! them through the payload.

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use async_trait::async_trait;
use tokio::sync::Mutex;
use wasmos_runtime_api::{
    Bytes, HostCall, HostCallContext, HostImports, RuntimeError, RuntimeResult, Value,
};

/// The interface name this bundle implements. Consumers register the
/// bundle against this exact string via [`HostImports::register`] —
/// the adapter matches it verbatim against the component's declared
/// import (see the wasmos-runtime-api docs on interface naming).
pub const IFACE_NAME: &str = "compose:dynlink/linker@0.1.0";

/// Resource name declared inside the interface. The wasmtime
/// dispatch surface uses this for method-string decoration:
/// `[method]instance.invoke`, `[drop]instance`.
pub const RESOURCE_NAME: &str = "instance";

/// A consumer-implemented backend that resolves + invokes on
/// endpoints named through the `compose:dynlink` protocol.
///
/// The trait is async because guest `[method]instance.invoke` calls
/// land inside wasmtime's async component-model dispatch — the host
/// implementation may issue outbound network I/O (e.g. sqlink's
/// SPI-live back-channel to a peer SQLite) and blocking there would
/// stall the whole executor.
///
/// `Handle` is the backend's own opaque per-resolve state — the
/// bundle stores it, keyed by a `u32` rep, and hands it back on
/// every `invoke` for that resource.
#[async_trait]
pub trait AsyncProviderBackend: Send + Sync + 'static {
    /// The backend's per-resolve state. Held by the bundle in a
    /// `Mutex<HashMap<u32, Handle>>` until the guest drops the
    /// resource.
    type Handle: Send + Sync + 'static;

    /// Resolve an endpoint by symbolic id (`namespace:name@version`
    /// or opaque). Returns a fresh handle on success.
    async fn resolve_by_id(&self, id: &str) -> Result<Self::Handle, DynlinkError>;

    /// Resolve an endpoint by content-addressed digest. Digest is
    /// backend-defined (typically blake3 or sha256). Returns a
    /// fresh handle on success.
    async fn resolve_by_digest(&self, digest: &[u8]) -> Result<Self::Handle, DynlinkError>;

    /// Invoke a method on a previously-resolved handle. `method` is
    /// a backend-defined method string; `payload` is opaque bytes
    /// (typically a CBOR envelope). Returns the method's return
    /// bytes.
    async fn invoke(
        &self,
        handle: &Self::Handle,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, DynlinkError>;

    /// Optional: hook fired when the guest drops a resolved handle.
    /// Default is a no-op; backends holding external resources
    /// (network connections, file handles) override to release
    /// them. Called with `handle` moved by value so the backend can
    /// consume it.
    async fn drop_handle(&self, _handle: Self::Handle) -> Result<(), DynlinkError> {
        Ok(())
    }
}

/// Error variant returned from an [`AsyncProviderBackend`] method.
///
/// The wire shape on the WIT side is `result<T, error>` where
/// `error` is opaque bytes today. The bundle lowers a
/// [`DynlinkError`] into the WIT `Err` variant by encoding the
/// `code` + `message` into a byte sequence — the exact encoding is
/// implementation-defined for v1 and consumers should not
/// round-trip through this shape blindly. Instead, backends that
/// want structured error surfacing carry their own error encoding
/// in the OK-path `payload` byte stream (sqlink does this).
#[derive(Debug, Clone)]
pub struct DynlinkError {
    /// Short machine-readable classifier — e.g. `"not-found"`,
    /// `"protocol-error"`, `"unauthorised"`. Not a stable API;
    /// consumers use it only for logging.
    pub code: String,
    /// Human-readable diagnostic — safe to surface to operators.
    pub message: String,
}

impl DynlinkError {
    /// Sugar constructor.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for DynlinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for DynlinkError {}

/// The [`HostCall`]-shaped adapter that plugs an
/// [`AsyncProviderBackend`] into wasmos's host-import surface.
///
/// Register on a [`HostImports`] set via [`Self::register_on`], hand
/// the set to [`ExecutionContext::with_host_imports`], then hand the
/// context to `Runtime::instantiate`. The wasmos-runtime-wasmtime-v48
/// adapter's `async_bridge_resource::install_host_imports` (or the
/// composite `install_host_imports_auto`) walks the set and installs
/// this bundle against the guest's `compose:dynlink/linker@0.1.0`
/// import — no wasmtime type crosses the caller's boundary.
pub struct ComposeDynlinkHostCall<B: AsyncProviderBackend> {
    backend: Arc<B>,
    /// Live handles keyed by rep. Drops on `on_resource_drop`.
    /// Held in a `Mutex` because compose:dynlink methods may
    /// dispatch concurrently across guest tasks under the async
    /// component model. See the module docstring for the state
    /// isolation caveat.
    handles: Arc<Mutex<HashMap<u32, B::Handle>>>,
    /// Fresh reps for newly-minted resources. Monotonic; never
    /// reused. wraps at u32::MAX but 4B live handles per process
    /// is not a realistic case for compose:dynlink.
    next_rep: Arc<AtomicU32>,
}

impl<B: AsyncProviderBackend> ComposeDynlinkHostCall<B> {
    /// Wrap a backend for wasmos host-import registration.
    pub fn new(backend: Arc<B>) -> Self {
        Self {
            backend,
            handles: Arc::new(Mutex::new(HashMap::new())),
            next_rep: Arc::new(AtomicU32::new(1)),
        }
    }

    /// Register `self` on a [`HostImports`] set under
    /// [`IFACE_NAME`]. Chainable — returns the set for fluent
    /// composition alongside other interface handlers.
    pub fn register_on(self, imports: HostImports) -> HostImports {
        imports.register(IFACE_NAME, Arc::new(self))
    }

    fn allocate_rep(&self) -> u32 {
        self.next_rep.fetch_add(1, Ordering::Relaxed)
    }

    async fn stash_handle(&self, rep: u32, handle: B::Handle) {
        let mut guard = self.handles.lock().await;
        guard.insert(rep, handle);
    }

    async fn take_handle(&self, rep: u32) -> Option<B::Handle> {
        let mut guard = self.handles.lock().await;
        guard.remove(&rep)
    }
}

#[async_trait]
impl<B: AsyncProviderBackend> HostCall for ComposeDynlinkHostCall<B> {
    async fn call(
        &self,
        ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "resolve-by-id" => {
                let id = extract_string(&args, 0, "resolve-by-id.id")?;
                match self.backend.resolve_by_id(&id).await {
                    Ok(handle) => {
                        let rep = self.allocate_rep();
                        self.stash_handle(rep, handle).await;
                        let resource_value =
                            ctx.new_host_resource(IFACE_NAME, RESOURCE_NAME, rep)?;
                        Ok(vec![ok_variant(resource_value)])
                    }
                    Err(e) => Ok(vec![err_variant(&e)]),
                }
            }
            "resolve-by-digest" => {
                let digest = extract_bytes(&args, 0, "resolve-by-digest.digest")?;
                match self.backend.resolve_by_digest(&digest).await {
                    Ok(handle) => {
                        let rep = self.allocate_rep();
                        self.stash_handle(rep, handle).await;
                        let resource_value =
                            ctx.new_host_resource(IFACE_NAME, RESOURCE_NAME, rep)?;
                        Ok(vec![ok_variant(resource_value)])
                    }
                    Err(e) => Ok(vec![err_variant(&e)]),
                }
            }
            "[method]instance.invoke" => {
                // args[0] is the resource; args[1] the method
                // string; args[2] the payload bytes.
                if args.len() != 3 {
                    return Err(RuntimeError::msg(format!(
                        "compose:dynlink invoke expected 3 args, got {}",
                        args.len()
                    )));
                }
                let rep = ctx.resource_rep(&args[0])?;
                let method_str = extract_string(&args, 1, "invoke.method")?;
                let payload = extract_bytes(&args, 2, "invoke.payload")?;

                // Hold the async Mutex across the backend call.
                // Serialises invokes on the same instance (safe;
                // the guest is single-threaded anyway) and keeps
                // the handle alive for the duration. Backends
                // whose invoke is long-lived and want parallelism
                // across instances hold their own async Mutex
                // internally — this outer lock is per
                // ComposeDynlinkHostCall, not per handle.
                let call_result = {
                    let guard = self.handles.lock().await;
                    match guard.get(&rep) {
                        Some(handle) => self.backend.invoke(handle, &method_str, &payload).await,
                        None => Err(DynlinkError::new(
                            "invalid-handle",
                            format!("compose:dynlink invoke on unknown rep {rep}"),
                        )),
                    }
                };
                match call_result {
                    Ok(bytes) => Ok(vec![ok_variant(Value::Bytes(Bytes::from(bytes)))]),
                    Err(e) => Ok(vec![err_variant(&e)]),
                }
            }
            other => {
                tracing::warn!(
                    iface = IFACE_NAME,
                    method = other,
                    "unknown compose:dynlink method"
                );
                Err(RuntimeError::msg(format!(
                    "compose:dynlink: unknown method {other:?}"
                )))
            }
        }
    }

    async fn on_resource_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<()> {
        if resource_name != RESOURCE_NAME {
            return Err(RuntimeError::msg(format!(
                "compose:dynlink: unexpected resource drop for {resource_name:?}"
            )));
        }
        if let Some(handle) = self.take_handle(rep).await {
            if let Err(e) = self.backend.drop_handle(handle).await {
                tracing::warn!(rep, error = %e, "compose:dynlink drop-handle failed");
            }
        }
        Ok(())
    }
}

// ── Value-tree extraction helpers ────────────────────────────────

fn extract_string(args: &[Value], idx: usize, label: &str) -> RuntimeResult<String> {
    let v = args.get(idx).ok_or_else(|| {
        RuntimeError::msg(format!(
            "compose:dynlink {label}: missing arg at index {idx}"
        ))
    })?;
    match v {
        Value::String(s) => Ok(s.clone().into()),
        other => Err(RuntimeError::msg(format!(
            "compose:dynlink {label}: expected string, got {other:?}"
        ))),
    }
}

fn extract_bytes(args: &[Value], idx: usize, label: &str) -> RuntimeResult<Vec<u8>> {
    let v = args.get(idx).ok_or_else(|| {
        RuntimeError::msg(format!(
            "compose:dynlink {label}: missing arg at index {idx}"
        ))
    })?;
    match v {
        Value::Bytes(b) => Ok(b.to_vec()),
        other => Err(RuntimeError::msg(format!(
            "compose:dynlink {label}: expected bytes, got {other:?}"
        ))),
    }
}

/// Lower into `result<T, error>` — the OK arm. Uses the dedicated
/// [`Value::Result`] variant that wasmos exposes for `result<T, E>`
/// payloads (see runtime/api/src/value.rs).
fn ok_variant(inner: Value) -> Value {
    Value::Result(Ok(Some(Box::new(inner))))
}

/// Lower into `result<T, error>` — the ERR arm. The wire shape for
/// the err payload is opaque bytes (see the module docstring's
/// error-encoding note); we serialise the `code|message` pair via
/// a `\0`-delimited byte sequence to keep it round-trippable in a
/// pinch without pulling in serde on the hot path.
fn err_variant(e: &DynlinkError) -> Value {
    let mut buf = Vec::with_capacity(e.code.len() + 1 + e.message.len());
    buf.extend_from_slice(e.code.as_bytes());
    buf.push(0);
    buf.extend_from_slice(e.message.as_bytes());
    Value::Result(Err(Some(Box::new(Value::Bytes(Bytes::from(buf))))))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EchoBackend;

    #[async_trait]
    impl AsyncProviderBackend for EchoBackend {
        type Handle = String;
        async fn resolve_by_id(&self, id: &str) -> Result<String, DynlinkError> {
            Ok(id.to_string())
        }
        async fn resolve_by_digest(&self, _d: &[u8]) -> Result<String, DynlinkError> {
            Ok("digest".to_string())
        }
        async fn invoke(
            &self,
            handle: &String,
            method: &str,
            payload: &[u8],
        ) -> Result<Vec<u8>, DynlinkError> {
            Ok(format!("{handle}/{method}/{}", payload.len()).into_bytes())
        }
    }

    #[test]
    fn iface_name_stable() {
        assert_eq!(IFACE_NAME, "compose:dynlink/linker@0.1.0");
        assert_eq!(RESOURCE_NAME, "instance");
    }

    #[test]
    fn dynlink_error_display() {
        let e = DynlinkError::new("not-found", "no endpoint id 'foo'");
        assert_eq!(format!("{e}"), "[not-found] no endpoint id 'foo'");
    }

    #[tokio::test]
    async fn backend_shape_compiles() {
        let backend = Arc::new(EchoBackend);
        let bundle = ComposeDynlinkHostCall::new(backend);
        let imports = HostImports::default();
        let _wired = bundle.register_on(imports);
    }
}
