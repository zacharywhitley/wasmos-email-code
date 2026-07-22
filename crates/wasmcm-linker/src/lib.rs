//! Component Model linking.
//!
//! Import / export matching by type (not by string) for the six externdesc
//! kinds: function, value, type, instance, component, module. Also handles
//! `with`-clause type substitution and capability-provider resolution
//! delegated by the runtime.
//!
//! Does NOT hard-wire any specific capability set (WASI, filesystem,
//! network). Providers are resolved through the runtime's capability
//! layer.
//!
//! Status: stub. Milestone 7 target.
