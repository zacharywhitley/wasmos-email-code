//! FortuneCookie broker registry — index brokers by interface-id.
//!
//! Normative references:
//!
//! - FC-0010 — Runtime Capability Broker § Root interface. Every
//!   authorised call carries an [`fc_broker::EffectiveGrant`] whose
//!   `interface` field pins the WIT interface the runtime must
//!   materialise. The runtime uses that identity to look up the concrete
//!   broker implementation. This crate provides that lookup.
//!
//! # Scope
//!
//! Today, examples hand-instantiate brokers and hard-code the
//! interface-to-broker mapping (see the runtime examples). FC-0010 § Root
//! interface envisions a runtime-level registry so brokers can be
//! discovered dynamically by the interface-id declared in an
//! `EffectiveGrant`. This crate is that registry.
//!
//! The crate deliberately ships standalone:
//!
//! - it defines a minimal [`Broker`] marker trait with a single
//!   `interface_id` accessor;
//! - it defines [`BrokerRegistry`] — an `InterfaceId → Arc<dyn Broker>`
//!   index with duplicate detection, structured lookup errors, and
//!   sorted `known_interfaces()` for diagnostics;
//! - it does **not** provide `Broker` implementations for `fc-broker-fs`,
//!   `fc-broker-http`, or `fc-broker-attenuation`, and it does not wire
//!   itself into `fc-runtime-wasmtime`. Both are follow-on work.
//!
//! Concrete broker traits (filesystem-broker, http-broker, ...) still
//! live in their own crates; this trait exists only so the registry can
//! store heterogeneous brokers behind an `Arc<dyn Broker>` and answer
//! "which broker owns this interface-id?".
//!
//! # Threading
//!
//! [`BrokerRegistry`] is [`Send`] + [`Sync`] and is designed to be
//! constructed once at runtime start-up and then shared, immutably, for
//! the lifetime of the runtime. Registrations happen during setup;
//! lookups happen on the hot request path. The internal index is a
//! plain `HashMap` — the registry is not mutated after start-up, so no
//! interior locking is required.
//!
//! # Example
//!
//! ```
//! use std::sync::Arc;
//! use fc_broker::InterfaceId;
//! use fc_broker_registry::{Broker, BrokerRegistry};
//!
//! struct FsBroker { iface: InterfaceId }
//! impl Broker for FsBroker {
//!     fn interface_id(&self) -> &InterfaceId { &self.iface }
//! }
//!
//! let fs = Arc::new(FsBroker {
//!     iface: InterfaceId::new("wasi", "filesystem", "types", "0.2.3"),
//! });
//! let mut registry = BrokerRegistry::new();
//! registry.register(fs.clone()).expect("first registration");
//!
//! let iface = InterfaceId::new("wasi", "filesystem", "types", "0.2.3");
//! let found = registry.get(&iface).expect("registered");
//! assert_eq!(found.interface_id(), &iface);
//! ```

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;

use fc_broker::InterfaceId;
use thiserror::Error;

// ---------------------------------------------------------------------------
// Broker trait
// ---------------------------------------------------------------------------

/// A broker that can be indexed in a [`BrokerRegistry`].
///
/// This trait is deliberately minimal — the registry only needs to
/// answer "which interface does this broker own?". Concrete broker
/// contracts (`request`, typed materialisation, ...) live in their own
/// traits in downstream crates; a real broker will typically implement
/// both this trait and the richer contract for its interface.
///
/// The `'static` bound lets the registry store `Arc<dyn Broker>`
/// without threading a lifetime through every call site. `Send + Sync`
/// is required so the registry itself can be shared across threads
/// (see the crate-level docs on threading).
pub trait Broker: Send + Sync + 'static {
    /// The interface-id this broker owns. Two brokers with the same
    /// [`InterfaceId::canonical`] rendering are considered the same
    /// interface for registry purposes; the registry rejects a second
    /// registration under the same canonical id with
    /// [`RegistryError::DuplicateInterface`].
    fn interface_id(&self) -> &InterfaceId;
}

// ---------------------------------------------------------------------------
// RegistryError
// ---------------------------------------------------------------------------

/// Errors surfaced by [`BrokerRegistry`].
///
/// Both variants carry the offending [`InterfaceId`] so callers can
/// render a useful diagnostic (e.g. "requested interface X was not
/// registered; the runtime knows [Y, Z]").
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RegistryError {
    /// A second broker was registered under an interface-id that was
    /// already claimed. Registration order is deterministic and every
    /// interface has exactly one owner (FC-0010 § Root interface); the
    /// registry refuses the duplicate rather than silently overwriting
    /// the first broker.
    #[error("duplicate broker registration for interface {}", .0.canonical())]
    DuplicateInterface(InterfaceId),

    /// A lookup asked for an interface-id that no broker in the
    /// registry owns. The `known` list carries every interface-id
    /// currently registered, sorted by canonical form, so the caller
    /// can render a "known interfaces" hint.
    #[error(
        "no broker registered for interface {}; known interfaces: [{}]",
        .requested.canonical(),
        .known.iter().map(InterfaceId::canonical).collect::<Vec<_>>().join(", "),
    )]
    UnknownInterface {
        /// The interface-id the caller asked for.
        requested: InterfaceId,
        /// The interface-ids the registry knows about, sorted by
        /// canonical form.
        known: Vec<InterfaceId>,
    },
}

// ---------------------------------------------------------------------------
// BrokerRegistry
// ---------------------------------------------------------------------------

/// An index from [`InterfaceId`] to [`Arc<dyn Broker>`].
///
/// The registry is populated at runtime start-up (typically by
/// `fc-runtime-wasmtime` in a follow-on task, once broker impls exist)
/// and then queried on every dynamic-acquisition call to decide which
/// broker materialises the interface pinned by an
/// [`fc_broker::EffectiveGrant`].
///
/// Interface identity is compared by the canonical
/// `namespace:package/interface@version` rendering, matching how the
/// runtime already indexes brokers today.
#[derive(Default)]
pub struct BrokerRegistry {
    // Key: `InterfaceId::canonical()` — the same string form the
    // runtime and audit trail use. Storing the canonical string keeps
    // lookups O(1) without leaning on `InterfaceId`'s `Hash` impl and
    // makes the sorted `known_interfaces()` output cheap to produce.
    brokers: HashMap<String, Arc<dyn Broker>>,
}

impl BrokerRegistry {
    /// Construct an empty registry.
    pub fn new() -> Self {
        Self {
            brokers: HashMap::new(),
        }
    }

    /// Register `broker` under its declared [`Broker::interface_id`].
    ///
    /// Returns [`RegistryError::DuplicateInterface`] if a broker is
    /// already registered under the same canonical interface-id. The
    /// existing registration is left in place — the registry never
    /// silently overwrites, so a caller that legitimately wants to
    /// replace a broker must drop and rebuild the registry.
    ///
    /// The parameter is typed `Arc<dyn Broker>`, but callers can pass
    /// a concrete `Arc<MyBroker>` directly: Rust performs the
    /// `Arc<MyBroker> → Arc<dyn Broker>` unsize coercion automatically
    /// at the call site (see the tests, which exercise both paths).
    /// Taking the erased type here — instead of a generic `Arc<B>`
    /// with an `Unsize<dyn Broker>` bound — sidesteps the need for
    /// unstable trait bounds while still accepting every caller shape.
    pub fn register(
        &mut self,
        broker: Arc<dyn Broker>,
    ) -> Result<(), RegistryError> {
        let iface = broker.interface_id().clone();
        let key = iface.canonical();
        if self.brokers.contains_key(&key) {
            return Err(RegistryError::DuplicateInterface(iface));
        }
        self.brokers.insert(key, broker);
        Ok(())
    }

    /// Look up the broker for `iface`, if any.
    ///
    /// Returns `None` when no broker is registered under the requested
    /// interface-id. Use [`Self::get_or_error`] when a missing broker
    /// is itself an error worth reporting.
    pub fn get(&self, iface: &InterfaceId) -> Option<Arc<dyn Broker>> {
        self.brokers.get(&iface.canonical()).cloned()
    }

    /// Look up the broker for `iface`, returning a structured error if
    /// it is missing.
    ///
    /// The error's `known` field lists every interface-id currently
    /// registered, sorted by canonical form, so diagnostics can render
    /// a useful "known interfaces" hint without a second call.
    pub fn get_or_error(
        &self,
        iface: &InterfaceId,
    ) -> Result<Arc<dyn Broker>, RegistryError> {
        match self.brokers.get(&iface.canonical()).cloned() {
            Some(broker) => Ok(broker),
            None => Err(RegistryError::UnknownInterface {
                requested: iface.clone(),
                known: self.known_interfaces(),
            }),
        }
    }

    /// Every interface-id currently registered, sorted by canonical
    /// form.
    ///
    /// Sorted output means iteration order is deterministic across
    /// runs — a diagnostic printed with this list will not reshuffle
    /// between processes, and tests can compare against a fixed
    /// vector.
    pub fn known_interfaces(&self) -> Vec<InterfaceId> {
        // The stored key IS the canonical form, so sort by key and
        // then project each stored broker's `interface_id` back out.
        // Projecting from the broker (rather than parsing the key)
        // avoids duplicating the canonical → InterfaceId round-trip
        // logic here.
        let mut keys: Vec<&String> = self.brokers.keys().collect();
        keys.sort();
        keys.into_iter()
            .map(|k| self.brokers[k].interface_id().clone())
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    // -----------------------------------------------------------------
    // Test fixtures
    // -----------------------------------------------------------------

    /// A stub [`Broker`] used only by this crate's unit tests.
    ///
    /// It holds a single field — the interface-id it claims. This is
    /// intentionally the ONLY `Broker` implementation this crate
    /// ships; wiring real broker crates (`fc-broker-fs`,
    /// `fc-broker-http`, `fc-broker-attenuation`) to implement
    /// [`Broker`] is a follow-on task.
    struct TestBroker {
        iface: InterfaceId,
    }

    impl TestBroker {
        fn new(iface: InterfaceId) -> Self {
            Self { iface }
        }
    }

    impl Broker for TestBroker {
        fn interface_id(&self) -> &InterfaceId {
            &self.iface
        }
    }

    fn iface_fs() -> InterfaceId {
        InterfaceId::new("wasi", "filesystem", "types", "0.2.3")
    }

    fn iface_http() -> InterfaceId {
        InterfaceId::new("wasi", "http", "types", "0.2.3")
    }

    fn iface_clocks() -> InterfaceId {
        InterfaceId::new("wasi", "clocks", "wall-clock", "0.2.3")
    }

    // -----------------------------------------------------------------
    // Positive round-trip
    // -----------------------------------------------------------------

    #[test]
    fn register_lookup_positive_round_trip() {
        let broker = Arc::new(TestBroker::new(iface_fs()));
        let mut registry = BrokerRegistry::new();
        registry.register(broker.clone()).expect("first registration");

        let found = registry.get(&iface_fs()).expect("broker present");
        assert_eq!(found.interface_id(), &iface_fs());
        // Same Arc, same object — pointer equality confirms the
        // registry hands back the concrete broker we handed in and
        // does not clone the underlying value.
        let expected: Arc<dyn Broker> = broker;
        assert!(Arc::ptr_eq(&found, &expected));
    }

    #[test]
    fn get_or_error_returns_broker_when_present() {
        let broker = Arc::new(TestBroker::new(iface_fs()));
        let mut registry = BrokerRegistry::new();
        registry.register(broker).expect("register");
        let found = registry
            .get_or_error(&iface_fs())
            .expect("get_or_error must succeed for a registered interface");
        assert_eq!(found.interface_id(), &iface_fs());
    }

    // -----------------------------------------------------------------
    // Multiple distinct brokers
    // -----------------------------------------------------------------

    #[test]
    fn register_two_distinct_brokers_and_iterate() {
        let mut registry = BrokerRegistry::new();
        registry
            .register(Arc::new(TestBroker::new(iface_fs())))
            .expect("register fs");
        registry
            .register(Arc::new(TestBroker::new(iface_http())))
            .expect("register http");

        assert_eq!(
            registry.get(&iface_fs()).map(|b| b.interface_id().clone()),
            Some(iface_fs()),
        );
        assert_eq!(
            registry.get(&iface_http()).map(|b| b.interface_id().clone()),
            Some(iface_http()),
        );

        // known_interfaces is sorted by canonical form. `filesystem`
        // sorts before `http` lexicographically.
        let known = registry.known_interfaces();
        assert_eq!(known, vec![iface_fs(), iface_http()]);
    }

    #[test]
    fn known_interfaces_is_sorted_regardless_of_insertion_order() {
        let mut registry = BrokerRegistry::new();
        // Insert in a different order to guard against "map iteration
        // order happened to be sorted" false positives.
        registry
            .register(Arc::new(TestBroker::new(iface_http())))
            .expect("http");
        registry
            .register(Arc::new(TestBroker::new(iface_clocks())))
            .expect("clocks");
        registry
            .register(Arc::new(TestBroker::new(iface_fs())))
            .expect("fs");

        let known = registry.known_interfaces();
        assert_eq!(known, vec![iface_clocks(), iface_fs(), iface_http()]);
    }

    #[test]
    fn known_interfaces_is_empty_on_a_fresh_registry() {
        let registry = BrokerRegistry::new();
        assert!(registry.known_interfaces().is_empty());
    }

    // -----------------------------------------------------------------
    // Duplicate registration
    // -----------------------------------------------------------------

    #[test]
    fn duplicate_registration_returns_duplicate_interface() {
        let mut registry = BrokerRegistry::new();
        registry
            .register(Arc::new(TestBroker::new(iface_fs())))
            .expect("first registration");
        let err = registry
            .register(Arc::new(TestBroker::new(iface_fs())))
            .expect_err("second registration must fail");
        assert_eq!(err, RegistryError::DuplicateInterface(iface_fs()));

        // The first broker is still there — a rejected duplicate must
        // not evict the incumbent.
        assert!(registry.get(&iface_fs()).is_some());
        assert_eq!(registry.known_interfaces(), vec![iface_fs()]);
    }

    // -----------------------------------------------------------------
    // Unknown lookup
    // -----------------------------------------------------------------

    #[test]
    fn unknown_lookup_returns_unknown_interface_with_known_listing() {
        let mut registry = BrokerRegistry::new();
        registry
            .register(Arc::new(TestBroker::new(iface_fs())))
            .expect("fs");
        registry
            .register(Arc::new(TestBroker::new(iface_http())))
            .expect("http");

        let missing = iface_clocks();
        // `Arc<dyn Broker>` does not implement `Debug`, so we cannot
        // use `expect_err` here (it prints the `Ok` value on failure).
        // Match directly on the `Result` instead.
        let result = registry.get_or_error(&missing);
        match result {
            Ok(_) => panic!("clocks was never registered but get_or_error succeeded"),
            Err(RegistryError::UnknownInterface { requested, known }) => {
                assert_eq!(requested, missing);
                assert_eq!(known, vec![iface_fs(), iface_http()]);
            }
            Err(other) => panic!("expected UnknownInterface, got {other:?}"),
        }
    }

    #[test]
    fn get_returns_none_when_not_registered() {
        let registry = BrokerRegistry::new();
        assert!(registry.get(&iface_fs()).is_none());
    }

    // -----------------------------------------------------------------
    // Send + Sync — concurrent lookup smoke test
    // -----------------------------------------------------------------

    #[test]
    fn registry_is_send_and_sync() {
        // Compile-time check: the registry must be shareable across
        // threads without a lock so downstream consumers can hold it in
        // an `Arc` on the hot request path.
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<BrokerRegistry>();
        assert_send_sync::<Arc<dyn Broker>>();
    }

    #[test]
    fn concurrent_lookup_smoke_test() {
        // Populate the registry, then hand out `Arc<BrokerRegistry>`
        // to N threads that each hammer `get_or_error`. This proves
        // the Send + Sync bounds are load-bearing and catches any
        // future refactor that accidentally introduces `!Sync`
        // interior mutability.
        let mut registry = BrokerRegistry::new();
        registry
            .register(Arc::new(TestBroker::new(iface_fs())))
            .expect("fs");
        registry
            .register(Arc::new(TestBroker::new(iface_http())))
            .expect("http");
        registry
            .register(Arc::new(TestBroker::new(iface_clocks())))
            .expect("clocks");
        let registry = Arc::new(registry);

        const THREADS: usize = 8;
        const ITERS: usize = 1_000;
        let ifaces = [iface_fs(), iface_http(), iface_clocks()];

        let mut handles = Vec::with_capacity(THREADS);
        for t in 0..THREADS {
            let registry = Arc::clone(&registry);
            let ifaces = ifaces.clone();
            handles.push(thread::spawn(move || {
                for i in 0..ITERS {
                    let iface = &ifaces[(t + i) % ifaces.len()];
                    let broker = registry
                        .get_or_error(iface)
                        .expect("all requested interfaces are registered");
                    assert_eq!(broker.interface_id(), iface);
                }
            }));
        }

        for h in handles {
            h.join().expect("thread panicked");
        }
    }

    // -----------------------------------------------------------------
    // Arc<dyn Broker> is a first-class registration path
    // -----------------------------------------------------------------

    #[test]
    fn register_accepts_arc_dyn_broker() {
        // The `B: Broker + ?Sized` bound in `register` exists so that
        // callers can hand in a pre-erased `Arc<dyn Broker>` — for
        // example a broker built by a factory that returns
        // `Arc<dyn Broker>` rather than a concrete type. Verify that
        // path compiles and works end-to-end.
        let erased: Arc<dyn Broker> = Arc::new(TestBroker::new(iface_fs()));
        let mut registry = BrokerRegistry::new();
        registry
            .register(erased)
            .expect("register through Arc<dyn Broker>");
        assert!(registry.get(&iface_fs()).is_some());
    }

    // -----------------------------------------------------------------
    // Error rendering
    // -----------------------------------------------------------------

    #[test]
    fn duplicate_interface_error_display_is_useful() {
        let err = RegistryError::DuplicateInterface(iface_fs());
        let rendered = format!("{err}");
        // Guard against a future refactor that drops the interface-id
        // from the error message — the whole point of carrying the
        // interface-id on the variant is to render it.
        assert!(
            rendered.contains("wasi:filesystem/types@0.2.3"),
            "expected canonical id in error, got: {rendered}",
        );
    }

    #[test]
    fn unknown_interface_error_display_lists_known_interfaces() {
        let err = RegistryError::UnknownInterface {
            requested: iface_clocks(),
            known: vec![iface_fs(), iface_http()],
        };
        let rendered = format!("{err}");
        assert!(rendered.contains("wasi:clocks/wall-clock@0.2.3"));
        assert!(rendered.contains("wasi:filesystem/types@0.2.3"));
        assert!(rendered.contains("wasi:http/types@0.2.3"));
    }
}
