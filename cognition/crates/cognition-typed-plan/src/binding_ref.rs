//! [`BindingRef`] — the key type addressing one
//! [`wasmos_compose::plan::ImportBinding`] entry inside a
//! [`TypedPlan`]'s side-tables.
//!
//! wasmos-compose's `ImportBinding` doesn't carry an id — the
//! binding's identity is its position in
//! `PlanV1.bindings`, plus optionally (consumer_id, import_name,
//! provider_id, export_name).  For side-table lookup, we key
//! by the (consumer_id, import_name, provider_id, export_name)
//! tuple which uniquely identifies a binding.  Position-in-vec
//! would work but breaks under bindings reorder.
//!
//! [`TypedPlan`]: crate::TypedPlan

use wasmos_compose::plan::{ComponentId, ImportBinding};

/// Identity of one `ImportBinding` inside a `PlanV1`.  Serves
/// as the side-table key for edge-mode / queue-config /
/// TypeTag entries in [`TypedPlan`].
///
/// The `consumer_id` field is `None` for root-plug bindings
/// (see wasmos-compose plan documentation).
///
/// [`TypedPlan`]: crate::TypedPlan
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BindingRef {
    /// The consumer component id, or `None` for root plug.
    pub consumer_id: Option<ComponentId>,
    /// Import name on the consumer side.
    pub import_name: String,
    /// The provider component id.
    pub provider_id: ComponentId,
    /// Export name on the provider side.
    pub export_name: String,
}

impl BindingRef {
    /// Construct a `BindingRef` from an
    /// `ImportBinding` — the natural key derivation.
    pub fn from_binding(b: &ImportBinding) -> Self {
        Self {
            consumer_id: b.consumer_id.clone(),
            import_name: b.import_name.clone(),
            provider_id: b.provider_id.clone(),
            export_name: b.export_name.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(consumer: Option<&str>, imp: &str, provider: &str, exp: &str) -> ImportBinding {
        ImportBinding {
            consumer_id: consumer.map(str::to_string),
            import_name: imp.into(),
            provider_id: provider.into(),
            export_name: exp.into(),
            rename: None,
        }
    }

    #[test]
    fn from_binding_captures_every_field() {
        let b = binding(Some("consumer"), "wasi:io/streams", "producer", "wasi:io/streams");
        let r = BindingRef::from_binding(&b);
        assert_eq!(r.consumer_id.as_deref(), Some("consumer"));
        assert_eq!(r.import_name, "wasi:io/streams");
        assert_eq!(r.provider_id, "producer");
        assert_eq!(r.export_name, "wasi:io/streams");
    }

    #[test]
    fn root_binding_has_none_consumer() {
        let b = binding(None, "cognition:vision/detect", "producer", "cognition:vision/detect");
        let r = BindingRef::from_binding(&b);
        assert!(r.consumer_id.is_none());
    }

    #[test]
    fn ref_is_hashable_for_side_table_use() {
        use std::collections::HashMap;
        let b1 = binding(Some("c"), "i", "p", "e");
        let b2 = binding(Some("c"), "i", "p", "e");
        let mut map = HashMap::new();
        map.insert(BindingRef::from_binding(&b1), "value");
        assert_eq!(map.get(&BindingRef::from_binding(&b2)), Some(&"value"));
    }

    #[test]
    fn different_bindings_have_different_refs() {
        let a = BindingRef::from_binding(&binding(Some("c"), "i", "p", "e"));
        let b = BindingRef::from_binding(&binding(Some("c"), "j", "p", "e"));
        assert_ne!(a, b);
    }
}
