//! Polymorphic component-implementation abstraction — [D-019][d-019]
//! Rust-side registry.
//!
//! ## What this is
//!
//! D-019's core claim: WIT is the contract; WebAssembly is one
//! implementation strategy among several. A consumer that asks the
//! registry for `wasmos:log/log@0.1.0` doesn't know or care which of
//! three implementation kinds answers:
//!
//! * `Wasm`  — a portable Wasm Component Model artefact
//!   ([`wasmtime::component::Component`]) instantiated on the shared
//!   engine. The status-quo path since Phase 1.
//! * `Host`  — a Rust struct implementing [`HostComponent`] that
//!   answers WIT calls directly in the runtime process. **Not JS.**
//!   A future "run JS in a Rust process" story (via componentize-js as
//!   a wasm sidecar) surfaces as another `Wasm` variant, not `Host`.
//! * `Remote` — an implementation reached over a transport. Placeholder
//!   for Phase-4+ remote adapters; the trait shape is intentionally
//!   thin so the transport landing can decide the wire.
//!
//! The three variants mirror the JS-side `ComponentImplementation`
//! union in `packages/host-component/src/types.ts`. The Rust side
//! ships speculatively — no Rust caller genuinely needs to route
//! across kinds yet — so the abstraction is in place before Phase-4+
//! consumers arrive.
//!
//! ## Wasm behaviour is byte-identical
//!
//! Existing session-actor and SSR render call sites now go through
//! [`ComponentImplementation::Wasm`], but the compiled component
//! flowing to `wasmtime::component::Linker::instantiate_pre` is the
//! same `Arc<Component>` as before. No existing test needs to change.
//!
//! ## Host / Remote dispatch surface
//!
//! [`HostComponent::invoke`] takes a method name and a `[HostValue]`
//! argument slice and returns a `HostValue` result. The value type is
//! deliberately a small, self-contained enum (`Null`, `Bool`, `S64`,
//! `F64`, `Str`, `List`, `Record`) so the abstraction pulls in no new
//! dependencies. When the Phase-4+ generator lands a proper WIT-to-
//! Rust host bindings target, the higher-fidelity value type it
//! produces will be adaptable to `HostValue`; alternatively the
//! generator can bypass this shape and speak wasmtime-shaped values
//! directly through a separate seam.
//!
//! [d-019]: ../../../docs/decisions.md#d-019

use std::fmt;
use std::sync::Arc;

use wasmtime::component::Component;

/// A polymorphic component implementation the registry can resolve to.
///
/// Consumers pattern-match on the variant to decide how to invoke the
/// component. See the [module doc](self) for the design rationale.
#[derive(Clone)]
pub enum ComponentImplementation {
    /// Portable Wasm Component Model artefact — instantiated on the
    /// shared engine by [`crate::LinkerBuilder`]-produced linkers.
    Wasm(Arc<Component>),
    /// Rust host implementation reachable via a [`HostComponent`]
    /// trait object. Dispatched by direct trait-method invocation on
    /// the current thread / task.
    Host(Arc<dyn HostComponent>),
    /// Placeholder for a remote implementation reached over a
    /// transport. Trait shape is intentionally minimal — no
    /// transport landing has decided the wire yet.
    Remote(Arc<dyn RemoteComponent>),
}

impl ComponentImplementation {
    /// Short tag (`"wasm"` / `"host"` / `"remote"`) suitable for log
    /// lines and audit records. Mirrors the `kind` field on the JS-side
    /// [`ComponentImplementation`] union.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            ComponentImplementation::Wasm(_) => "wasm",
            ComponentImplementation::Host(_) => "host",
            ComponentImplementation::Remote(_) => "remote",
        }
    }

    /// The WIT interface identifier the implementation advertises.
    ///
    /// `Wasm` variants return `None` — the interface set is discovered
    /// by inspecting the compiled component's exports, not by asking
    /// the variant. `Host` and `Remote` variants return the id their
    /// respective trait implementation carries.
    #[must_use]
    pub fn interface_id(&self) -> Option<&str> {
        match self {
            ComponentImplementation::Wasm(_) => None,
            ComponentImplementation::Host(h) => Some(h.interface_id()),
            ComponentImplementation::Remote(r) => Some(r.interface_id()),
        }
    }

    /// If this is a `Wasm` variant, borrow the compiled component.
    ///
    /// The session actor and SSR render actor use this to keep the
    /// wasmtime instantiation path byte-identical to the pre-D-019
    /// shape — matching produces the same `Arc<Component>` the old
    /// `ComponentCache::get_or_compile` returned directly.
    #[must_use]
    pub fn as_wasm(&self) -> Option<&Arc<Component>> {
        match self {
            ComponentImplementation::Wasm(c) => Some(c),
            _ => None,
        }
    }

    /// If this is a `Host` variant, borrow the trait object.
    #[must_use]
    pub fn as_host(&self) -> Option<&Arc<dyn HostComponent>> {
        match self {
            ComponentImplementation::Host(h) => Some(h),
            _ => None,
        }
    }

    /// If this is a `Remote` variant, borrow the trait object.
    #[must_use]
    pub fn as_remote(&self) -> Option<&Arc<dyn RemoteComponent>> {
        match self {
            ComponentImplementation::Remote(r) => Some(r),
            _ => None,
        }
    }
}

impl fmt::Debug for ComponentImplementation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ComponentImplementation::Wasm(_) => {
                f.debug_tuple("Wasm").field(&"<Component>").finish()
            }
            ComponentImplementation::Host(h) => f
                .debug_struct("Host")
                .field("interface_id", &h.interface_id())
                .finish(),
            ComponentImplementation::Remote(r) => f
                .debug_struct("Remote")
                .field("interface_id", &r.interface_id())
                .finish(),
        }
    }
}

/// A Rust host implementation of a WIT interface, dispatched by direct
/// method call.
///
/// Implementations MUST be `Send + Sync` — the runtime is
/// multi-threaded and may invoke a single component from any task.
/// Method dispatch runs on the calling thread; long-running work
/// should hand off to whatever async executor the caller is running
/// on, not block the runtime.
///
/// **This trait does not run JavaScript.** A JS-shaped Vela
/// extension lives on the JS side (`@wasmos/host-component`); running
/// JS inside a Rust process would need a componentize-js sidecar and
/// would surface as a `Wasm` variant, not `Host`.
pub trait HostComponent: Send + Sync {
    /// Fully-qualified WIT interface identifier, e.g.
    /// `wasmos:log/log@0.1.0`. Mirrors the JS-side `world` field on
    /// the host variant of `ComponentImplementation`.
    fn interface_id(&self) -> &str;

    /// Invoke a method on this implementation.
    ///
    /// Method names are the WIT-declared function names; the argument
    /// slice's shape is defined by the interface. Implementations
    /// should return [`ComponentError::MethodNotFound`] for names the
    /// interface does not declare and [`ComponentError::InvalidArgs`]
    /// for shape mismatches.
    fn invoke(&self, method: &str, args: &[HostValue]) -> Result<HostValue, ComponentError>;
}

/// A remote implementation reached over a transport. Placeholder —
/// no transport landing has committed to a wire shape yet.
///
/// The trait carries only `interface_id` today; a Phase-4+ landing
/// will extend it with the actual invoke surface. Kept as a distinct
/// variant on [`ComponentImplementation`] so the registry can reason
/// about locality (a caller that wants to short-circuit past a
/// remote-only implementation can pattern-match on the variant
/// without downcasting).
pub trait RemoteComponent: Send + Sync {
    /// Fully-qualified WIT interface identifier this remote
    /// implementation claims to satisfy.
    fn interface_id(&self) -> &str;

    /// Opaque endpoint hint — the transport landing will decide the
    /// concrete meaning (URL, DID, service address, ...). Kept as a
    /// `&str` so no wire type is baked in prematurely.
    fn endpoint(&self) -> &str;
}

/// A minimal, dependency-free value shape for [`HostComponent::invoke`]
/// arguments and results.
///
/// The variant set covers the common WIT-Value primitives without
/// pulling in the wasmtime `Val` type (which would drag the entire
/// wasmtime API across the trait boundary) or a serde value tree
/// (which would tie the abstraction to a specific serialization
/// story). A future generator target that wants richer fidelity can
/// use a wider value type through its own seam; this shape is what
/// the abstraction ships with by default.
#[derive(Debug, Clone, PartialEq)]
pub enum HostValue {
    /// Absence of a value — used for methods that return unit and for
    /// missing optional fields.
    Null,
    /// A boolean.
    Bool(bool),
    /// A 64-bit signed integer — covers WIT's `s8`..`s64` on the
    /// receiver side.
    S64(i64),
    /// A 64-bit float.
    F64(f64),
    /// A UTF-8 string.
    Str(String),
    /// An ordered list of values.
    List(Vec<HostValue>),
    /// An ordered record — key-value pairs preserving insertion order
    /// so a generator can match WIT-record field ordering.
    Record(Vec<(String, HostValue)>),
}

/// Error surface for [`HostComponent::invoke`].
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum ComponentError {
    /// The requested method is not declared by the interface.
    #[error("method not found: {0}")]
    MethodNotFound(String),
    /// Argument shape did not match the interface's declared signature
    /// (wrong arity, wrong variant, wrong nested type).
    #[error("invalid arguments for {method}: {reason}")]
    InvalidArgs { method: String, reason: String },
    /// The implementation ran but failed. Free-form message.
    #[error("host component error: {0}")]
    Internal(String),
    /// A `Remote`-side transport error surfaced through the
    /// abstraction. Reserved for the Phase-4+ transport landing;
    /// current in-process `Host` invocations do not produce it.
    #[error("remote transport error: {0}")]
    Transport(String),
}

impl ComponentError {
    /// Convenience: free-form `Internal` error.
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::Internal(msg.into())
    }

    /// Convenience: an `InvalidArgs` with a method + reason.
    pub fn invalid_args(method: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::InvalidArgs {
            method: method.into(),
            reason: reason.into(),
        }
    }
}

// ---------------------------------------------------------------------
// Test-only mocks shared with `component_cache` tests.
// ---------------------------------------------------------------------

/// Minimal test-only helpers used by unit tests in this crate. Not
/// part of the public API — the `#[cfg(test)]` gate keeps the module
/// out of non-test builds entirely.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Minimal in-crate mock implementing [`HostComponent`]. Echoes
    /// the first argument back as the result of `echo`; returns
    /// [`ComponentError::MethodNotFound`] for anything else. Used by
    /// tests in this module and by tests in [`crate::component_cache`].
    #[derive(Debug)]
    pub(crate) struct EchoHost {
        pub id: &'static str,
    }

    impl HostComponent for EchoHost {
        fn interface_id(&self) -> &str {
            self.id
        }

        fn invoke(&self, method: &str, args: &[HostValue]) -> Result<HostValue, ComponentError> {
            match method {
                "echo" => match args {
                    [v] => Ok(v.clone()),
                    other => Err(ComponentError::invalid_args(
                        "echo",
                        format!("expected 1 arg, got {}", other.len()),
                    )),
                },
                "boom" => Err(ComponentError::internal("boom!")),
                _ => Err(ComponentError::MethodNotFound(method.to_string())),
            }
        }
    }

    /// Minimal in-crate mock implementing [`RemoteComponent`].
    #[derive(Debug)]
    pub(crate) struct StubRemote {
        pub id: &'static str,
        pub endpoint: &'static str,
    }

    impl RemoteComponent for StubRemote {
        fn interface_id(&self) -> &str {
            self.id
        }
        fn endpoint(&self) -> &str {
            self.endpoint
        }
    }
}

// ---------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::test_support::{EchoHost, StubRemote};
    use super::*;

    #[test]
    fn host_variant_kind_is_host() {
        let h: Arc<dyn HostComponent> = Arc::new(EchoHost {
            id: "wasmos:log/log@0.1.0",
        });
        let impl_ = ComponentImplementation::Host(h);
        assert_eq!(impl_.kind(), "host");
    }

    #[test]
    fn remote_variant_kind_is_remote() {
        let r: Arc<dyn RemoteComponent> = Arc::new(StubRemote {
            id: "wasmos:log/log@0.1.0",
            endpoint: "unix:///dev/null",
        });
        let impl_ = ComponentImplementation::Remote(r);
        assert_eq!(impl_.kind(), "remote");
    }

    #[test]
    fn host_interface_id_forwards_from_trait() {
        let h: Arc<dyn HostComponent> = Arc::new(EchoHost {
            id: "wasmos:log/log@0.1.0",
        });
        let impl_ = ComponentImplementation::Host(h);
        assert_eq!(impl_.interface_id(), Some("wasmos:log/log@0.1.0"));
    }

    #[test]
    fn remote_interface_id_forwards_from_trait() {
        let r: Arc<dyn RemoteComponent> = Arc::new(StubRemote {
            id: "wasmos:log/log@0.1.0",
            endpoint: "unix:///dev/null",
        });
        let impl_ = ComponentImplementation::Remote(r);
        assert_eq!(impl_.interface_id(), Some("wasmos:log/log@0.1.0"));
    }

    #[test]
    fn host_component_invoke_echo_round_trips() {
        let host = EchoHost {
            id: "wasmos:log/log@0.1.0",
        };
        let out = host
            .invoke("echo", &[HostValue::Str("hello".to_string())])
            .expect("echo should succeed");
        assert_eq!(out, HostValue::Str("hello".to_string()));
    }

    #[test]
    fn host_component_invoke_unknown_method_returns_method_not_found() {
        let host = EchoHost {
            id: "wasmos:log/log@0.1.0",
        };
        let err = host
            .invoke("does-not-exist", &[])
            .expect_err("unknown method should error");
        assert_eq!(
            err,
            ComponentError::MethodNotFound("does-not-exist".to_string())
        );
    }

    #[test]
    fn host_component_invoke_bad_arity_returns_invalid_args() {
        let host = EchoHost {
            id: "wasmos:log/log@0.1.0",
        };
        let err = host
            .invoke("echo", &[])
            .expect_err("bad arity should error");
        match err {
            ComponentError::InvalidArgs { method, reason } => {
                assert_eq!(method, "echo");
                assert!(reason.contains("expected 1 arg"), "reason={reason}");
            }
            other => panic!("expected InvalidArgs, got {other:?}"),
        }
    }

    #[test]
    fn host_component_invoke_internal_error_propagates() {
        let host = EchoHost {
            id: "wasmos:log/log@0.1.0",
        };
        let err = host.invoke("boom", &[]).expect_err("boom should error");
        assert!(matches!(err, ComponentError::Internal(_)));
    }

    #[test]
    fn component_implementation_variants_are_send_and_sync() {
        // Compile-time assertion: dyn traits carry `Send + Sync`, so
        // the enum itself is `Send + Sync`.
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ComponentImplementation>();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn host_component_invocation_survives_spawn_across_task() {
        let impl_ = ComponentImplementation::Host(Arc::new(EchoHost {
            id: "wasmos:log/log@0.1.0",
        }));
        // Move the trait object into a spawned task and dispatch from
        // there — validates the `Send + Sync` bound holds under a
        // real tokio spawn, not just in a type-level check.
        let handle = tokio::spawn(async move {
            let host = impl_.as_host().expect("host variant").clone();
            host.invoke("echo", &[HostValue::S64(42)])
        });
        let res = handle.await.expect("spawn joined");
        assert_eq!(res.unwrap(), HostValue::S64(42));
    }

    #[test]
    fn as_wasm_returns_none_for_non_wasm_variants() {
        let h: Arc<dyn HostComponent> = Arc::new(EchoHost { id: "x" });
        let impl_ = ComponentImplementation::Host(h);
        assert!(impl_.as_wasm().is_none());
    }

    #[test]
    fn as_host_and_as_remote_are_mutually_exclusive() {
        let h: Arc<dyn HostComponent> = Arc::new(EchoHost { id: "x" });
        let host_impl = ComponentImplementation::Host(h);
        assert!(host_impl.as_host().is_some());
        assert!(host_impl.as_remote().is_none());

        let r: Arc<dyn RemoteComponent> = Arc::new(StubRemote {
            id: "x",
            endpoint: "y",
        });
        let remote_impl = ComponentImplementation::Remote(r);
        assert!(remote_impl.as_remote().is_some());
        assert!(remote_impl.as_host().is_none());
    }

    #[test]
    fn component_error_helper_constructors() {
        let e = ComponentError::internal("boom");
        assert_eq!(e, ComponentError::Internal("boom".to_string()));

        let e = ComponentError::invalid_args("m", "r");
        assert_eq!(
            e,
            ComponentError::InvalidArgs {
                method: "m".to_string(),
                reason: "r".to_string(),
            }
        );
    }
}
