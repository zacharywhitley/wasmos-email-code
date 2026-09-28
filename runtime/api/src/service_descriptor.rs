//! WasmOS Execution Model — [`ServiceDescriptor`] +
//! [`DescriptorRegistry`].
//!
//! Slice 5 (2026-09-27) of the execution-model arc. See
//! `docs/design/runtime-abstraction/wasmos-execution-model.md`.
//!
//! A service is self-describing: it declares what interfaces
//! it `provides`, what interfaces it `requires`, what
//! capabilities its bind pass will consume, and what engines
//! it's portable across. Consumers register their services'
//! descriptors on the spec; resolution walks the descriptor
//! graph recursively — a component import matches any
//! descriptor whose `provides` list covers it, and each such
//! descriptor's `requires` list contributes further imports
//! the resolver has to satisfy in turn.
//!
//! ## Slice 5 scope
//!
//! * The [`ServiceDescriptor`] type + [`DescriptorRegistry`].
//! * `ResolutionPlan` uses the registry when a
//!   `HostImports`-registered handler doesn't cover an import.
//! * Cycle detection — recursive resolution over a
//!   maliciously-formed registry that has `A requires B` and
//!   `B requires A` errors instead of stack-overflowing.
//!
//! ## Slice 5 non-scope
//!
//! * Descriptor distribution / registry format. The registry
//!   is a Rust `Vec<ServiceDescriptor>` populated at build
//!   time; there's no on-disk format, no npm-style resolver.
//! * Version-range matching. A `provides` entry names an
//!   exact interface identity today; wildcards / version
//!   ranges are a follow-on.
//! * Portability enforcement. `portability` is recorded but
//!   the resolver doesn't check it against the runtime's
//!   metadata yet — that's Slice 6.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

extern crate alloc;

/// Execution characteristics of a service — how it dispatches
/// under async / sync facades.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionCharacteristic {
    /// Service body is sync — safe under `sync_dispatch`.
    Sync,
    /// Service body is async — needs an executor.
    Async,
    /// Service body may be either — the adapter picks.
    Either,
}

/// Which adapters a service is known to run on. Purely
/// informational in Slice 5; Slice 6+ can check against
/// [`crate::metadata::RuntimeMetadata::adapter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Portability {
    /// Adapter identifiers this service supports (e.g.
    /// `"wasmtime-v48"`, `"wamr-cm"`, `"browser"`).
    pub adapters: Vec<String>,
}

/// The self-description of a bindable service.
#[derive(Debug, Clone)]
pub struct ServiceDescriptor {
    /// Stable service identity — matches the string a
    /// [`crate::context::ServiceGrant::service_identity`]
    /// implementation returns.
    pub identity: String,

    /// Service version. Free-form today; adopters use SemVer
    /// where they can.
    pub version: String,

    /// WIT-canonical interface names this service satisfies
    /// when bound (`wasmos:sqlite/database@1`, …). A
    /// component import matches this service if the import
    /// name appears here.
    pub provides: Vec<String>,

    /// WIT-canonical interface names this service depends on
    /// — sub-services that must be resolvable in the same
    /// spec. Empty for leaf services.
    pub requires: Vec<String>,

    /// Capability tokens the service's bind pass grants
    /// (matches [`crate::authority::AuthorityGraph`] delegated
    /// identities). Purely descriptive — the actual delegator
    /// call sites are still the source of truth.
    pub capabilities: Vec<String>,

    /// How the service dispatches.
    pub execution: ExecutionCharacteristic,

    /// Which adapters the service supports.
    pub portability: Portability,
}

impl ServiceDescriptor {
    /// Convenience constructor for a leaf service — no
    /// `requires`, no capabilities, ambient portability. Use
    /// [`Self::builder`] or field-init for anything richer.
    pub fn leaf(
        identity: impl Into<String>,
        version: impl Into<String>,
        provides: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            identity: identity.into(),
            version: version.into(),
            provides: provides.into_iter().map(Into::into).collect(),
            requires: Vec::new(),
            capabilities: Vec::new(),
            execution: ExecutionCharacteristic::Either,
            portability: Portability {
                adapters: Vec::new(),
            },
        }
    }

    /// True if this service claims to satisfy the WIT
    /// interface named `import`.
    pub fn provides_interface(&self, import: &str) -> bool {
        self.provides.iter().any(|p| p == import)
    }
}

/// A registry of [`ServiceDescriptor`]s the resolver consults.
///
/// Backed by a `Vec` — descriptors are looked up by linear
/// scan today. Consumers register services at spec-build
/// time; the resolver walks the registry when an import
/// isn't covered by a `HostImports` handler.
///
/// Distinct from [`crate::services::DescriptorRegistry`], which
/// is the older bind-time registry that mutates an
/// [`crate::context::ExecutionContext`] directly.
/// `DescriptorRegistry` is DESCRIPTIVE (what a service claims
/// about itself); `services::DescriptorRegistry` is IMPERATIVE
/// (install these interfaces on the context now). Slice 5
/// intentionally splits the two — the descriptor layer is
/// engine-independent metadata, while the bind layer is
/// where the actual host-import wiring happens.
#[derive(Debug, Clone, Default)]
pub struct DescriptorRegistry {
    descriptors: Vec<ServiceDescriptor>,
}

/// Error from a [`DescriptorRegistry`] operation.
#[derive(Debug, PartialEq, Eq)]
pub enum RegistryError {
    /// Two descriptors registered under the same `identity`.
    DuplicateIdentity {
        /// The duplicate identity.
        identity: String,
    },
}

impl core::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RegistryError::DuplicateIdentity { identity } => write!(
                f,
                "service-registry: identity {identity:?} already registered"
            ),
        }
    }
}

impl core::error::Error for RegistryError {}

impl DescriptorRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a service descriptor. Errs on duplicate
    /// identity — the registry is a set on `identity`, not a
    /// bag.
    pub fn register(
        &mut self,
        descriptor: ServiceDescriptor,
    ) -> Result<(), RegistryError> {
        if self
            .descriptors
            .iter()
            .any(|d| d.identity == descriptor.identity)
        {
            return Err(RegistryError::DuplicateIdentity {
                identity: descriptor.identity,
            });
        }
        self.descriptors.push(descriptor);
        Ok(())
    }

    /// The first descriptor whose `provides` covers `import`,
    /// or `None`.
    pub fn find_provider(&self, import: &str) -> Option<&ServiceDescriptor> {
        self.descriptors
            .iter()
            .find(|d| d.provides_interface(import))
    }

    /// Look up a descriptor by identity.
    pub fn get(&self, identity: &str) -> Option<&ServiceDescriptor> {
        self.descriptors.iter().find(|d| d.identity == identity)
    }

    /// Every descriptor in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &ServiceDescriptor> {
        self.descriptors.iter()
    }

    /// Count of registered descriptors.
    pub fn len(&self) -> usize {
        self.descriptors.len()
    }

    /// True if no descriptors are registered.
    pub fn is_empty(&self) -> bool {
        self.descriptors.is_empty()
    }

    /// Recursively resolve `import` against the registry.
    /// Returns the full chain: the identity of the descriptor
    /// that satisfies `import`, followed by identities of
    /// every descriptor pulled in by that service's
    /// `requires` (transitively).
    ///
    /// Cycle detection: if the resolver revisits a
    /// descriptor already on the current chain, it returns
    /// [`RecursiveResolveError::Cycle`] naming the identity.
    ///
    /// Missing sub-requires: if a descriptor's `requires`
    /// names an interface no descriptor covers, returns
    /// [`RecursiveResolveError::UnsatisfiedTransitive`]
    /// naming the missing interface + the descriptor that
    /// needed it.
    pub fn resolve_recursive(
        &self,
        import: &str,
    ) -> Result<Vec<String>, RecursiveResolveError> {
        let mut chain = Vec::new();
        self.resolve_step(import, &mut chain)?;
        Ok(chain)
    }

    fn resolve_step(
        &self,
        import: &str,
        chain: &mut Vec<String>,
    ) -> Result<(), RecursiveResolveError> {
        let provider = self.find_provider(import).ok_or_else(|| {
            RecursiveResolveError::NoProvider {
                interface: import.to_string(),
            }
        })?;
        if chain.contains(&provider.identity) {
            return Err(RecursiveResolveError::Cycle {
                identity: provider.identity.clone(),
            });
        }
        chain.push(provider.identity.clone());
        for req in &provider.requires {
            match self.resolve_step(req, chain) {
                Ok(()) => {}
                Err(RecursiveResolveError::NoProvider { interface }) => {
                    return Err(RecursiveResolveError::UnsatisfiedTransitive {
                        interface,
                        needed_by: provider.identity.clone(),
                    });
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// Error from [`DescriptorRegistry::resolve_recursive`].
#[derive(Debug, PartialEq, Eq)]
pub enum RecursiveResolveError {
    /// No descriptor in the registry `provides` the named
    /// interface. Different from
    /// [`Self::UnsatisfiedTransitive`] — this one names a
    /// TOP-LEVEL import that no service covers.
    NoProvider {
        /// The WIT interface no service claimed.
        interface: String,
    },

    /// A descriptor's `requires` names an interface no
    /// descriptor covers. Names the missing interface and the
    /// descriptor that needed it — the diagnostic distinction
    /// from the top-level miss.
    UnsatisfiedTransitive {
        /// The transitively-required interface no service
        /// covers.
        interface: String,
        /// The descriptor that has this interface in its
        /// `requires` list.
        needed_by: String,
    },

    /// The registry has a `A → B → A` cycle (or deeper).
    /// Names the identity where the cycle was detected.
    Cycle {
        /// The identity that appears twice on the current
        /// resolution chain.
        identity: String,
    },
}

impl core::fmt::Display for RecursiveResolveError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RecursiveResolveError::NoProvider { interface } => write!(
                f,
                "no service in the registry provides interface {interface:?}"
            ),
            RecursiveResolveError::UnsatisfiedTransitive { interface, needed_by } => write!(
                f,
                "descriptor {needed_by:?} requires interface {interface:?} but no service provides it"
            ),
            RecursiveResolveError::Cycle { identity } => write!(
                f,
                "cycle in service registry at identity {identity:?}"
            ),
        }
    }
}

impl core::error::Error for RecursiveResolveError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(id: &str, provides: &[&str], requires: &[&str]) -> ServiceDescriptor {
        ServiceDescriptor {
            identity: id.to_string(),
            version: "0.1.0".to_string(),
            provides: provides.iter().map(|s| s.to_string()).collect(),
            requires: requires.iter().map(|s| s.to_string()).collect(),
            capabilities: Vec::new(),
            execution: ExecutionCharacteristic::Either,
            portability: Portability {
                adapters: Vec::new(),
            },
        }
    }

    #[test]
    fn leaf_constructor_produces_a_minimal_descriptor() {
        let d = ServiceDescriptor::leaf(
            "wasmos:noop",
            "1.0.0",
            ["wasmos:noop/iface@1"],
        );
        assert_eq!(d.identity, "wasmos:noop");
        assert_eq!(d.provides.len(), 1);
        assert!(d.requires.is_empty());
    }

    #[test]
    fn find_provider_matches_declared_provides() {
        let mut reg = DescriptorRegistry::new();
        reg.register(service(
            "wasmos-sqlite",
            &["wasmos:sqlite/database@1"],
            &[],
        ))
        .unwrap();
        assert!(reg.find_provider("wasmos:sqlite/database@1").is_some());
        assert!(reg.find_provider("wasmos:http/client@1").is_none());
    }

    #[test]
    fn register_rejects_duplicate_identity() {
        let mut reg = DescriptorRegistry::new();
        reg.register(service("dup", &["a"], &[])).unwrap();
        let err = reg.register(service("dup", &["b"], &[])).unwrap_err();
        assert_eq!(
            err,
            RegistryError::DuplicateIdentity {
                identity: "dup".to_string()
            }
        );
    }

    #[test]
    fn resolve_recursive_walks_leaf_service() {
        let mut reg = DescriptorRegistry::new();
        reg.register(service("leaf", &["iface:a"], &[])).unwrap();
        let chain = reg.resolve_recursive("iface:a").unwrap();
        assert_eq!(chain, vec!["leaf".to_string()]);
    }

    #[test]
    fn resolve_recursive_walks_requires_chain() {
        // db → storage → clock
        let mut reg = DescriptorRegistry::new();
        reg.register(service("db", &["iface:db"], &["iface:storage"]))
            .unwrap();
        reg.register(service("storage", &["iface:storage"], &["iface:clock"]))
            .unwrap();
        reg.register(service("clock", &["iface:clock"], &[]))
            .unwrap();
        let chain = reg.resolve_recursive("iface:db").unwrap();
        assert_eq!(chain, vec!["db", "storage", "clock"]);
    }

    #[test]
    fn resolve_recursive_detects_cycle() {
        // a requires b, b requires a
        let mut reg = DescriptorRegistry::new();
        reg.register(service("a", &["iface:a"], &["iface:b"]))
            .unwrap();
        reg.register(service("b", &["iface:b"], &["iface:a"]))
            .unwrap();
        let err = reg.resolve_recursive("iface:a").unwrap_err();
        assert!(matches!(err, RecursiveResolveError::Cycle { .. }));
    }

    #[test]
    fn resolve_recursive_reports_missing_top_level() {
        let reg = DescriptorRegistry::new();
        let err = reg.resolve_recursive("iface:missing").unwrap_err();
        assert_eq!(
            err,
            RecursiveResolveError::NoProvider {
                interface: "iface:missing".to_string()
            }
        );
    }

    #[test]
    fn resolve_recursive_reports_missing_transitive() {
        // db requires storage; no storage in registry.
        let mut reg = DescriptorRegistry::new();
        reg.register(service("db", &["iface:db"], &["iface:storage"]))
            .unwrap();
        let err = reg.resolve_recursive("iface:db").unwrap_err();
        assert_eq!(
            err,
            RecursiveResolveError::UnsatisfiedTransitive {
                interface: "iface:storage".to_string(),
                needed_by: "db".to_string(),
            }
        );
    }
}
