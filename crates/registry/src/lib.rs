//! In-process WasmOS service registry (M4 mock).
//!
//! Real WasmOS will back this with a durable, cross-process registry.
//! The trait shape is what matters — anything holding an `Arc<Registry>`
//! doesn't care whether services are in-process or reached across a
//! boundary later on.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;

/// Everything the registry knows about a service is expressed through
/// this trait. The service is otherwise opaque — clients get an
/// `Arc<dyn Service>` back from [`Registry::get`] and downcast in the
/// consuming crate. That downcast is the seam future WasmOS will
/// replace with a real RPC path.
pub trait Service: Send + Sync + std::any::Any {
    /// Stable id, e.g. `"http-server"`. Two services can share a name
    /// only if the second call to `register` intentionally replaces
    /// the first — the registry is last-write-wins.
    fn name(&self) -> &str;

    /// JSON description surfaced by `GET /services` on the control
    /// plane. Should be small and non-secret.
    fn describe(&self) -> Value;

    fn as_any(&self) -> &dyn std::any::Any;
}

#[derive(Default)]
pub struct Registry {
    services: Mutex<HashMap<String, Arc<dyn Service>>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, service: Arc<dyn Service>) {
        let name = service.name().to_string();
        self.services.lock().unwrap().insert(name, service);
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Service>> {
        self.services.lock().unwrap().get(name).cloned()
    }

    /// Downcast helper — try to get a service by name AND type.
    /// The registry stores `Arc<dyn Service>`; consumers know their
    /// concrete type and want a typed handle back.
    pub fn get_as<T: Service + 'static>(&self, name: &str) -> Option<Arc<T>> {
        let s = self.get(name)?;
        // `Arc<dyn Service>` can be downcast to `Arc<T>` only if we
        // reconstruct the pointer through `Any`. We take the trait
        // object by shared ref, downcast, and clone the Arc.
        let any_ref = s.as_any();
        if any_ref.is::<T>() {
            // Round-trip through Arc<dyn Any> to leverage its downcast.
            let arc_any: Arc<dyn std::any::Any + Send + Sync> = unsafe {
                // Safety: `T: Send + Sync` (guaranteed via `Service: Send + Sync`),
                // and the concrete `T` under the `dyn Service` is `T: Any`
                // by the trait's supertrait.
                Arc::from_raw(Arc::into_raw(s) as *const (dyn std::any::Any + Send + Sync))
            };
            arc_any.downcast::<T>().ok()
        } else {
            None
        }
    }

    pub fn list(&self) -> Vec<Value> {
        self.services
            .lock()
            .unwrap()
            .values()
            .map(|s| s.describe())
            .collect()
    }

    pub fn remove(&self, name: &str) -> Option<Arc<dyn Service>> {
        self.services.lock().unwrap().remove(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        name: String,
        detail: String,
    }
    impl Service for Fake {
        fn name(&self) -> &str {
            &self.name
        }
        fn describe(&self) -> Value {
            serde_json::json!({ "name": self.name, "detail": self.detail })
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    #[test]
    fn register_get_list() {
        let r = Registry::new();
        r.register(Arc::new(Fake {
            name: "alpha".into(),
            detail: "one".into(),
        }));
        r.register(Arc::new(Fake {
            name: "beta".into(),
            detail: "two".into(),
        }));
        assert_eq!(r.list().len(), 2);
        let got = r.get("alpha").unwrap();
        assert_eq!(got.name(), "alpha");
    }

    #[test]
    fn last_write_wins() {
        let r = Registry::new();
        r.register(Arc::new(Fake { name: "svc".into(), detail: "v1".into() }));
        r.register(Arc::new(Fake { name: "svc".into(), detail: "v2".into() }));
        let got = r.get("svc").unwrap();
        assert_eq!(got.describe()["detail"], "v2");
    }

    #[test]
    fn get_as_typed() {
        let r = Registry::new();
        r.register(Arc::new(Fake { name: "svc".into(), detail: "one".into() }));
        let typed: Arc<Fake> = r.get_as("svc").unwrap();
        assert_eq!(typed.detail, "one");
    }

    #[test]
    fn get_as_wrong_type_returns_none() {
        struct Other;
        impl Service for Other {
            fn name(&self) -> &str { "svc" }
            fn describe(&self) -> Value { serde_json::json!({}) }
            fn as_any(&self) -> &dyn std::any::Any { self }
        }
        let r = Registry::new();
        r.register(Arc::new(Fake { name: "svc".into(), detail: "one".into() }));
        assert!(r.get_as::<Other>("svc").is_none());
    }
}
