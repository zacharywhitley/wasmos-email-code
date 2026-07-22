//! Deferred-feature ledger and enumeration.
//!
//! Every Preview-3 / speculative feature that the wire format can carry
//! but v0.1 will not execute is *representable* in the IR so a decoder
//! can round-trip a component that mentions it. The runtime returns
//! `Unsupported(Feature)` at first touch; promoting a feature to
//! executable is a matter of replacing one match arm and clearing the
//! bit in [`FeatureSet`].
//!
//! The list here tracks the gating legend from
//! `docs/milestones/m1-artifacts/research-cm-binary.md`
//! (🪙 / 🔀 / 🧵 / 🧵② / 📝 / 🗺️ / 🔧).

/// Coarse-grained feature tag.
///
/// Attached to [`crate::canon::DeferredCanon`] entries and reflected in
/// [`FeatureSet`] at the [`crate::Component`] level so tooling can ask
/// "does this component mention async?" without walking every canon.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Feature {
    /// Async: streams / futures / tasks / subtasks / waitables /
    /// backpressure / context. 🔀
    Async,
    /// Explicit-thread scheduling primitives. 🧵
    Threads,
    /// Shared-everything threads (Preview 3+ addendum). 🧵②
    SharedThreads,
    /// `error-context` type + built-ins. 📝
    ErrorContext,
    /// `map` value type. 🗺️
    MapType,
    /// Fixed-length list value type. 🔧
    FixedLengthList,
    /// Value section / component-level `start`. 🪙
    Values,
    /// `stream` value type + associated built-ins. 🔀
    Stream,
    /// `future` value type + associated built-ins. 🔀
    Future,
}

/// A ledger of which deferred features a decoded component references.
///
/// Populated by the parser as it encounters gated constructs. The
/// validator then refuses execution of any component whose ledger has
/// unset engine bits.
// Rationale: this is intentionally a wide struct of orthogonal
// feature flags — clippy's "state machine or two-variant enum" hint
// is the wrong shape here because these bits are independently
// toggleable and consumed one-by-one at gate points.
#[allow(clippy::struct_excessive_bools)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct FeatureSet {
    /// Component references any async construct (🔀).
    pub async_: bool,
    /// Component references explicit-thread primitives (🧵).
    pub threads: bool,
    /// Component references shared-everything-threads primitives (🧵②).
    pub shared_threads: bool,
    /// Component references `error-context` (📝).
    pub error_context: bool,
    /// Component references the `map` type (🗺️).
    pub map_type: bool,
    /// Component references fixed-length lists (🔧).
    pub fixed_length_list: bool,
    /// Component references the value section or component-level start
    /// (🪙).
    pub values: bool,
    /// Component references `stream<T>` (🔀).
    pub stream: bool,
    /// Component references `future<T>` (🔀).
    pub future: bool,
}

impl FeatureSet {
    /// A fresh ledger with every feature off.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            async_: false,
            threads: false,
            shared_threads: false,
            error_context: false,
            map_type: false,
            fixed_length_list: false,
            values: false,
            stream: false,
            future: false,
        }
    }

    /// Mark `feature` as referenced.
    pub fn mark(&mut self, feature: Feature) {
        match feature {
            Feature::Async => self.async_ = true,
            Feature::Threads => self.threads = true,
            Feature::SharedThreads => self.shared_threads = true,
            Feature::ErrorContext => self.error_context = true,
            Feature::MapType => self.map_type = true,
            Feature::FixedLengthList => self.fixed_length_list = true,
            Feature::Values => self.values = true,
            Feature::Stream => self.stream = true,
            Feature::Future => self.future = true,
        }
    }

    /// Whether the ledger records `feature`.
    #[must_use]
    pub fn has(self, feature: Feature) -> bool {
        match feature {
            Feature::Async => self.async_,
            Feature::Threads => self.threads,
            Feature::SharedThreads => self.shared_threads,
            Feature::ErrorContext => self.error_context,
            Feature::MapType => self.map_type,
            Feature::FixedLengthList => self.fixed_length_list,
            Feature::Values => self.values,
            Feature::Stream => self.stream,
            Feature::Future => self.future,
        }
    }
}
