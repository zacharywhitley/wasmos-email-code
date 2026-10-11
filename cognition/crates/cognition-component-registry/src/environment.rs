//! [`Environment`] — the "current-runtime" fingerprint the
//! registry checks a component's [`ImplementationMetadata`]
//! against for [`ComponentRegistry::executable_in`].
//!
//! Trivial by design.  Two sets — supported wasm targets and
//! available runtime features — plus a set of capabilities the
//! caller is willing to grant.  A component descriptor is
//! executable in an environment iff:
//!
//! 1. `impl.target` appears in `env.supported_targets`.
//! 2. Every `impl.required_features[i]` appears in
//!    `env.runtime_features`.
//! 3. Every `component.capabilities[i]` appears in
//!    `env.granted_capabilities`.
//!
//! [`ImplementationMetadata`]: crate::descriptor::ImplementationMetadata
//! [`ComponentRegistry::executable_in`]: crate::ComponentRegistry::executable_in

use std::collections::HashSet;

/// The runtime fingerprint the registry checks against.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Environment {
    /// The wasm target triples / component-model levels this
    /// environment can load.  Example: `["wasm32-wasip2",
    /// "wasm32-wasip3"]`.
    pub supported_targets: HashSet<String>,
    /// Runtime features available (e.g. `webgpu`, `wasi-threads`,
    /// `jspi`, `simd`).  Component `required_features` are
    /// checked against this set.
    pub runtime_features: HashSet<String>,
    /// Capability TRIs the caller consents to grant components
    /// (e.g. `host:camera@1.0.0`, `host:filesystem/read`).  If a
    /// component asks for capabilities outside this set, it
    /// isn't executable in this environment.
    pub granted_capabilities: HashSet<String>,
}

impl Environment {
    /// A permissive fingerprint — every target, feature, and
    /// capability declared satisfied.  Useful in tests.  Note:
    /// permissive doesn't imply the component actually gets
    /// executed with those grants; it's a "would-be-executable"
    /// check.
    pub fn permissive() -> Self {
        Self::default()
    }

    /// Add a supported target and return `self` for chaining.
    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.supported_targets.insert(target.into());
        self
    }

    /// Add a runtime feature and return `self` for chaining.
    pub fn with_feature(mut self, feature: impl Into<String>) -> Self {
        self.runtime_features.insert(feature.into());
        self
    }

    /// Grant a capability and return `self` for chaining.
    pub fn grant(mut self, capability: impl Into<String>) -> Self {
        self.granted_capabilities.insert(capability.into());
        self
    }

    /// Are all `needed` capabilities present in the grant set?
    pub(crate) fn grants_all<'a, I>(&self, needed: I) -> bool
    where
        I: IntoIterator<Item = &'a String>,
    {
        needed.into_iter().all(|c| self.granted_capabilities.contains(c))
    }

    /// Are all `required` features present?
    pub(crate) fn has_all_features<'a, I>(&self, required: I) -> bool
    where
        I: IntoIterator<Item = &'a String>,
    {
        required.into_iter().all(|f| self.runtime_features.contains(f))
    }

    /// Does this environment support the given target?
    pub(crate) fn supports_target(&self, target: &str) -> bool {
        target.is_empty() || self.supported_targets.contains(target)
    }
}
