//! Shared-memory imports for core-module instantiation (ADR-0029
//! Phase 6.5.b).
//!
//! Applies only to [`crate::Runtime::instantiate_module`] — the
//! component-model instantiate path does not consume this field. The
//! last of the three girder-migration primitives: pair-registers a
//! [`SharedMemory`] handle against a `(module_name, memory_name)`
//! key so the adapter can install it as the module's imported
//! memory before instantiation.
//!
//! Landed to serve girder-runtime's shared-region TVM path — girder
//! holds one [`SharedMemory`] per region and hands each guest a
//! memory import bound to it, so guests in the same region see the
//! same memory.

use std::collections::BTreeMap;

use crate::shared_memory::SharedMemory;

/// The set of shared-memory imports a caller is passing through
/// [`crate::ExecutionContext::with_shared_memory_imports`] or
/// [`crate::ExecutionContext::with_shared_memory_import`].
///
/// Registration key is `(module_name, memory_name)` — mirrors the
/// core-Wasm two-level import namespace (e.g. `("env", "memory")`).
/// The value is an owned [`SharedMemory`] handle; the caller may
/// keep a separate handle to the same allocation via
/// [`SharedMemory::clone_handle`] for host-side reads/writes after
/// the guest is instantiated.
#[derive(Default)]
pub struct SharedMemoryImports {
    /// `(module, name)` → memory. `BTreeMap` for deterministic
    /// iteration order (matches [`crate::CoreImports`]).
    pub(crate) memories: BTreeMap<(String, String), SharedMemory>,
}

impl SharedMemoryImports {
    /// Construct an empty set.
    pub fn new() -> Self {
        Self {
            memories: BTreeMap::new(),
        }
    }

    /// Register a shared-memory handle for a `(module, name)` pair.
    /// The same pair registered twice keeps the LAST registration —
    /// silent override, matching [`crate::CoreImports::register`].
    pub fn register(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        memory: SharedMemory,
    ) -> Self {
        self.memories.insert((module.into(), name.into()), memory);
        self
    }

    /// Look up a memory handle. Adapter-facing.
    pub fn get(&self, module: &str, name: &str) -> Option<&SharedMemory> {
        self.memories.get(&(module.to_string(), name.to_string()))
    }

    /// Iterate `((module, name), memory)` pairs. Adapter-facing.
    pub fn iter(&self) -> impl Iterator<Item = (&(String, String), &SharedMemory)> {
        self.memories.iter()
    }

    /// True when no imports are registered.
    pub fn is_empty(&self) -> bool {
        self.memories.is_empty()
    }

    /// Number of registered imports.
    pub fn len(&self) -> usize {
        self.memories.len()
    }
}

impl std::fmt::Debug for SharedMemoryImports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedMemoryImports")
            .field("memories", &self.memories.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared_memory::{SharedMemoryImpl, WASM_PAGE_SIZE};
    use std::any::Any;
    use std::sync::Arc;

    struct FakeShared;
    impl SharedMemoryImpl for FakeShared {
        fn size_pages(&self) -> u64 {
            1
        }
        fn data_size_bytes(&self) -> usize {
            WASM_PAGE_SIZE
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    fn a_handle() -> SharedMemory {
        SharedMemory::from_impl(Arc::new(FakeShared))
    }

    #[test]
    fn empty_default() {
        let imports = SharedMemoryImports::new();
        assert!(imports.is_empty());
        assert_eq!(imports.len(), 0);
        assert!(imports.get("env", "mem").is_none());
    }

    #[test]
    fn register_then_get() {
        let imports = SharedMemoryImports::new().register("env", "mem", a_handle());
        assert!(!imports.is_empty());
        assert_eq!(imports.len(), 1);
        assert!(imports.get("env", "mem").is_some());
        assert!(imports.get("env", "other").is_none());
    }

    #[test]
    fn same_key_overwrites() {
        let imports = SharedMemoryImports::new()
            .register("env", "mem", a_handle())
            .register("env", "mem", a_handle());
        assert_eq!(imports.len(), 1, "same (module, name) must not accumulate");
    }

    #[test]
    fn iter_yields_keys_in_deterministic_order() {
        let imports = SharedMemoryImports::new()
            .register("env", "b", a_handle())
            .register("env", "a", a_handle());
        let keys: Vec<_> = imports.iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(
            keys,
            vec![
                ("env".to_string(), "a".to_string()),
                ("env".to_string(), "b".to_string()),
            ],
            "BTreeMap key order must be deterministic — matches CoreImports"
        );
    }
}
