//! String-keyed registry of `Arc<T>` values, shared by
//! [`BrokerRegistry`] and [`PrincipalResolverRegistry`].
//!
//! [`BrokerRegistry`]: https://docs.rs/fc-broker-registry
//! [`PrincipalResolverRegistry`]: https://docs.rs/fc-principal-resolver
//!
//! Both consumer registries had, prior to this crate, near-identical
//! HashMap-plus-duplicate-check implementations. This crate factors
//! that plumbing out so behaviour stays in lock-step and a third
//! keyed-registry surface doesn't grow another copy.
//!
//! The wrappers own their domain error types (`DuplicateInterface`,
//! `DuplicateScheme`, ...) and translate the shared "duplicate key"
//! outcome at the wrapper boundary, so the diagnostics the runtime
//! surfaces still name the concrete concept the caller cares about.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;

/// String-keyed registry of `Arc<T>` values.
///
/// `T` is `?Sized` so callers can store trait objects
/// (`KeyedRegistry<dyn Broker>`, `KeyedRegistry<dyn PrincipalResolver>`).
/// Registration refuses duplicate keys — the intent is exactly-one
/// owner per key — but the "duplicate" outcome is surfaced as a plain
/// `Err(())`; the wrapper builds its own error carrying the key in the
/// caller's domain type.
///
/// Lookups return `Option<Arc<T>>`; the wrapper builds an "unknown key"
/// error using [`Self::known`] when it needs a rich diagnostic.
pub struct KeyedRegistry<T: ?Sized> {
    entries: HashMap<String, Arc<T>>,
}

impl<T: ?Sized> KeyedRegistry<T> {
    /// Construct an empty registry.
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Register `value` under `key`.
    ///
    /// Returns `Err(())` when `key` is already registered — the wrapper
    /// builds a domain-typed error from the key it already had in hand.
    /// The existing entry is left in place; the registry never silently
    /// overwrites.
    pub fn register(&mut self, key: String, value: Arc<T>) -> Result<(), ()> {
        if self.entries.contains_key(&key) {
            return Err(());
        }
        self.entries.insert(key, value);
        Ok(())
    }

    /// Look up the value for `key`, if any.
    pub fn get(&self, key: &str) -> Option<Arc<T>> {
        self.entries.get(key).cloned()
    }

    /// Every registered key, sorted alphabetically.
    ///
    /// Sorted so downstream diagnostics render deterministically and
    /// tests can compare against fixed vectors.
    pub fn known(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.entries.keys().cloned().collect();
        keys.sort();
        keys
    }

    /// `true` iff no keys are registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of registered keys.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

impl<T: ?Sized> Default for KeyedRegistry<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    trait Value: Send + Sync {
        fn tag(&self) -> &str;
    }
    struct Fixed(&'static str);
    impl Value for Fixed {
        fn tag(&self) -> &str {
            self.0
        }
    }

    #[test]
    fn register_then_get() {
        let mut r: KeyedRegistry<dyn Value> = KeyedRegistry::new();
        r.register("a".into(), Arc::new(Fixed("A"))).unwrap();
        assert_eq!(r.get("a").unwrap().tag(), "A");
        assert!(r.get("b").is_none());
    }

    #[test]
    fn duplicate_returns_err_and_preserves_original() {
        let mut r: KeyedRegistry<dyn Value> = KeyedRegistry::new();
        r.register("a".into(), Arc::new(Fixed("first"))).unwrap();
        assert!(r
            .register("a".into(), Arc::new(Fixed("second")))
            .is_err());
        // First registration wins.
        assert_eq!(r.get("a").unwrap().tag(), "first");
    }

    #[test]
    fn known_is_sorted() {
        let mut r: KeyedRegistry<dyn Value> = KeyedRegistry::new();
        r.register("charlie".into(), Arc::new(Fixed("c"))).unwrap();
        r.register("alpha".into(), Arc::new(Fixed("a"))).unwrap();
        r.register("bravo".into(), Arc::new(Fixed("b"))).unwrap();
        assert_eq!(r.known(), vec!["alpha", "bravo", "charlie"]);
    }

    #[test]
    fn empty_and_len_track_state() {
        let mut r: KeyedRegistry<dyn Value> = KeyedRegistry::new();
        assert!(r.is_empty());
        assert_eq!(r.len(), 0);
        r.register("a".into(), Arc::new(Fixed("A"))).unwrap();
        assert!(!r.is_empty());
        assert_eq!(r.len(), 1);
    }
}
