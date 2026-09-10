//! `wasmos-capability` — capability / provider model for wasmos-init.
//!
//! Phase 4 of the phased rollout in ADR-0006. Everything here is:
//!
//! * `no_std` + `alloc`. Bootstrap runs before there is a std runtime.
//! * Deliberately decoupled from the Component Model. The resolver
//!   (Phase 5) uses these types to pick a `component-model` provider,
//!   so this crate has to be usable when CM is not yet available.
//! * Pure data + a tiny in-memory registry. No serialization surface
//!   yet — later phases will layer serde or a custom TLV frame on top
//!   without changing these shapes.
//!
//! ## Shape (design §9–§11.3, §18)
//!
//! ```text
//! CapabilityId    — namespaced string identifier (e.g. `component-model`).
//! Capability      — a logical facility. Carries id + version + taxonomy.
//! Requirement     — a bind-time need: capability + class + policy.
//! Provider        — an implementation of a capability, plus provenance
//!                   and trust metadata.
//! ProviderRegistry — CapabilityId -> Vec<Provider>. Insertion order kept.
//! ```
//!
//! The registry is intentionally the dumbest possible structure. Phase
//! 5's resolver will consume it; providers are Rust-owned values, not
//! type-erased trait objects, so the resolver can add rank / filter
//! passes without a dyn indirection at every step.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

// ---------------------------------------------------------------------
// CapabilityId
// ---------------------------------------------------------------------

/// Stable namespaced identifier for a capability.
///
/// Grammar matches ADR-0006 §9 — a namespace, an optional dotted path,
/// and no whitespace. Kept as a plain `String` so callers pick their own
/// vocabulary; the resolver treats it as an opaque key.
///
/// Examples: `component-model`, `crypto.sign`, `wasi.filesystem`,
/// `resource-limits.memory-max`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CapabilityId(String);

impl CapabilityId {
    /// Construct a new `CapabilityId` from anything string-like.
    ///
    /// Whitespace is rejected because a `CapabilityId` is used as a map
    /// key and shows up in operator-facing explanations — silent
    /// whitespace ambiguity is a diagnostic footgun. Empty ids are
    /// rejected for the same reason. All other bytes are accepted; the
    /// grammar is intentionally loose so vendor namespaces don't need
    /// to teach this crate about their prefixes.
    ///
    /// # Errors
    ///
    /// Returns [`CapabilityIdError::Empty`] on an empty string and
    /// [`CapabilityIdError::Whitespace`] if any whitespace byte is
    /// present.
    pub fn new(id: impl Into<String>) -> Result<Self, CapabilityIdError> {
        let id = id.into();
        if id.is_empty() {
            return Err(CapabilityIdError::Empty);
        }
        if id.chars().any(char::is_whitespace) {
            return Err(CapabilityIdError::Whitespace);
        }
        Ok(Self(id))
    }

    /// Borrow the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume `self` and return the owned identifier.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Display for CapabilityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Errors that can arise from [`CapabilityId::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityIdError {
    /// The supplied identifier was the empty string.
    Empty,
    /// The identifier contained a whitespace character.
    Whitespace,
}

impl fmt::Display for CapabilityIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("capability id must not be empty"),
            Self::Whitespace => f.write_str("capability id must not contain whitespace"),
        }
    }
}

// ---------------------------------------------------------------------
// Capability
// ---------------------------------------------------------------------

/// A logical facility that a running `WasmOS` system may need or provide.
///
/// Multiple providers may back the same `Capability`; the resolver
/// (Phase 5) picks between them using `Requirement` class + policy plus
/// the metadata in `Provider`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    /// Namespaced identifier — the key used in the registry.
    pub id: CapabilityId,
    /// Optional semantic-version-ish label. Free-form string; the
    /// resolver's version comparator has not been designed yet.
    pub version: Option<String>,
    /// Human-readable summary. Not consumed by the resolver; carried
    /// through so explanations (design §14) can print something useful.
    pub summary: Option<String>,
    /// Free-form tags — useful for taxonomy queries ("all crypto",
    /// "all wasi.*"). No fixed vocabulary; the caller chooses.
    pub tags: Vec<String>,
}

impl Capability {
    /// Construct a bare capability with just an id.
    #[must_use]
    pub fn new(id: CapabilityId) -> Self {
        Self {
            id,
            version: None,
            summary: None,
            tags: Vec::new(),
        }
    }

    /// Chainable version setter.
    #[must_use]
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// Chainable summary setter.
    #[must_use]
    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// Append a tag.
    #[must_use]
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }
}

// ---------------------------------------------------------------------
// Requirement
// ---------------------------------------------------------------------

/// How strictly a `Requirement` must be satisfied by a provider.
///
/// From design §11.3. `Forbidden` is a real class, not a joke — the
/// resolver uses it to reject providers even when nothing else asks
/// for the same capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequirementClass {
    /// Must be satisfied. Boot fails if no provider matches.
    Required,
    /// Should be satisfied. Boot proceeds without it but records why.
    Preferred,
    /// May be satisfied. No consequence if absent.
    Optional,
    /// Must NOT be satisfied. Providers matching this capability are
    /// rejected outright.
    Forbidden,
}

/// A bind-time constraint on the running system.
///
/// The `policy` bag is passed through to the resolver unchanged — its
/// vocabulary is defined by whoever composes the config (usually the
/// controller). Keeping it a `BTreeMap` of strings avoids coupling the
/// core types to any specific policy DSL and keeps trait bounds simple
/// for the resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    /// The capability being required.
    pub capability: CapabilityId,
    /// How strictly.
    pub class: RequirementClass,
    /// Free-form key/value bag consumed by the resolver.
    pub policy: BTreeMap<String, String>,
}

impl Requirement {
    /// Build a `Required` requirement with no policy.
    #[must_use]
    pub fn required(capability: CapabilityId) -> Self {
        Self {
            capability,
            class: RequirementClass::Required,
            policy: BTreeMap::new(),
        }
    }

    /// Build a `Preferred` requirement with no policy.
    #[must_use]
    pub fn preferred(capability: CapabilityId) -> Self {
        Self {
            capability,
            class: RequirementClass::Preferred,
            policy: BTreeMap::new(),
        }
    }

    /// Build an `Optional` requirement with no policy.
    #[must_use]
    pub fn optional(capability: CapabilityId) -> Self {
        Self {
            capability,
            class: RequirementClass::Optional,
            policy: BTreeMap::new(),
        }
    }

    /// Build a `Forbidden` requirement with no policy.
    #[must_use]
    pub fn forbidden(capability: CapabilityId) -> Self {
        Self {
            capability,
            class: RequirementClass::Forbidden,
            policy: BTreeMap::new(),
        }
    }

    /// Chainable policy insertion.
    #[must_use]
    pub fn with_policy(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.policy.insert(key.into(), value.into());
        self
    }
}

// ---------------------------------------------------------------------
// Provider provenance (design §10)
// ---------------------------------------------------------------------

/// Where a `Provider` came from — the "how did this end up in my system"
/// answer that operator UX (design §24) and the audit log need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderProvenance {
    /// Host-implemented native code — e.g. the outer Rust embedder
    /// providing wasi.filesystem via `wasmtime-wasi`.
    HostNative,
    /// Native to the underlying runtime engine — e.g. wasmtime's own
    /// component-model support.
    RuntimeNative,
    /// Backed by hardware — e.g. TPM-attested key material.
    HardwareBacked,
    /// A `host:*` WIT interface — the host promises to satisfy the
    /// contract, but we don't know the implementation.
    HostInterface,
    /// Provisioned by an operator at boot (e.g. mounted secrets, keys
    /// injected before init).
    Provisioned,
    /// A wasmos-authored service component — e.g. wasmos:audit-log.
    WasmosService,
    /// Synthesized by wasmos — the `WasmCM` runtime-guest is the
    /// canonical example (design §20).
    Synthesized,
    /// A pure-software fallback shipped with wasmos. Weakest tier;
    /// picked only when nothing else claims the capability.
    SoftwareFallback,
}

impl fmt::Display for ProviderProvenance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::HostNative => "host-native",
            Self::RuntimeNative => "runtime-native",
            Self::HardwareBacked => "hardware-backed",
            Self::HostInterface => "host-interface",
            Self::Provisioned => "provisioned",
            Self::WasmosService => "wasmos-service",
            Self::Synthesized => "synthesized",
            Self::SoftwareFallback => "software-fallback",
        })
    }
}

// ---------------------------------------------------------------------
// Provider trust (design §18)
// ---------------------------------------------------------------------

/// A property of a provider's trust model. Providers carry a *set* of
/// these — trust is not scalar.
///
/// Represented as a `u32` bitflag under the hood so we can OR sets
/// cheaply while staying `no_std` + `alloc`-only (no `bitflags` dep,
/// which would need a new workspace dep to appear).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderTrust(u32);

/// A single trust property, per design §18.
///
/// The bit layout is stable; new properties append at higher bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum TrustProperty {
    /// Backed by a physical trust root (TPM, HSM, secure element).
    HardwareBacked = 1 << 0,
    /// Provider allows key material to be extracted from its
    /// trust envelope.
    ExtractableKey = 1 << 1,
    /// Provider holds non-extractable keys — the strong crypto case.
    NonExtractableKey = 1 << 2,
    /// Provider can produce a remote attestation.
    Attestable = 1 << 3,
    /// Provider state survives reboot / process exit.
    Persistent = 1 << 4,
    /// Provider state is ephemeral — cleared on exit.
    Ephemeral = 1 << 5,
    /// Pure software root of trust (weakest tier).
    SoftwareBacked = 1 << 6,
}

impl ProviderTrust {
    /// Empty trust set — a provider with no explicit trust claims.
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Construct a `ProviderTrust` from a single property.
    #[must_use]
    pub const fn only(property: TrustProperty) -> Self {
        Self(property as u32)
    }

    /// Include a property in the trust set (chainable).
    #[must_use]
    pub const fn with(mut self, property: TrustProperty) -> Self {
        self.0 |= property as u32;
        self
    }

    /// True iff `property` is included in the trust set.
    #[must_use]
    pub const fn contains(self, property: TrustProperty) -> bool {
        self.0 & (property as u32) != 0
    }

    /// True iff the trust set is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Return the raw bitset. Escape hatch for serializers.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }
}

impl Default for ProviderTrust {
    fn default() -> Self {
        Self::empty()
    }
}

// ---------------------------------------------------------------------
// Provider
// ---------------------------------------------------------------------

/// Stable identifier for a specific provider implementation.
///
/// Distinct from `CapabilityId`: a `ProviderId` names an implementation
/// (`adapter-wasmtime`, `wasmcm-runtime-guest`), while a `CapabilityId`
/// names what is being implemented (`component-model`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProviderId(String);

impl ProviderId {
    /// Construct a new `ProviderId`.
    ///
    /// Same restrictions as [`CapabilityId::new`] — non-empty, no
    /// whitespace.
    ///
    /// # Errors
    ///
    /// Returns [`CapabilityIdError`] under the same conditions as
    /// `CapabilityId::new`.
    pub fn new(id: impl Into<String>) -> Result<Self, CapabilityIdError> {
        let id = id.into();
        if id.is_empty() {
            return Err(CapabilityIdError::Empty);
        }
        if id.chars().any(char::is_whitespace) {
            return Err(CapabilityIdError::Whitespace);
        }
        Ok(Self(id))
    }

    /// Borrow as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An implementation of one or more capabilities.
///
/// The `requires` / `optional_requires` / `provides` triple is what the
/// resolver reads. `configuration` is opaque key/value passed through
/// unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    /// Stable name for this provider implementation.
    pub id: ProviderId,
    /// The capability this provider claims. A provider that satisfies
    /// several capabilities appears once per capability in the registry
    /// (with the same `id`); `provides` mirrors the full set for
    /// resolver-side cross-checks.
    pub capability: CapabilityId,
    /// Where the provider came from. Drives explainability.
    pub provenance: ProviderProvenance,
    /// Trust properties the provider claims to satisfy.
    pub trust: ProviderTrust,
    /// Capabilities this provider needs to function.
    pub requires: Vec<CapabilityId>,
    /// Capabilities this provider can take advantage of but does not
    /// need. Used by the resolver's rank pass.
    pub optional_requires: Vec<CapabilityId>,
    /// Every capability this provider satisfies. Redundant with the
    /// registry insertion path but kept on the provider so the resolver
    /// can cross-check.
    pub provides: Vec<CapabilityId>,
    /// Free-form version tag. Comparator is not defined yet.
    pub version: Option<String>,
    /// Provider-specific configuration passed through to the
    /// implementation. Not consumed here.
    pub configuration: BTreeMap<String, String>,
}

impl Provider {
    /// Minimal constructor — everything else is added chainably.
    #[must_use]
    pub fn new(id: ProviderId, capability: CapabilityId, provenance: ProviderProvenance) -> Self {
        Self {
            id,
            capability: capability.clone(),
            provenance,
            trust: ProviderTrust::empty(),
            requires: Vec::new(),
            optional_requires: Vec::new(),
            provides: alloc::vec![capability],
            version: None,
            configuration: BTreeMap::new(),
        }
    }

    /// Set the trust set (chainable).
    #[must_use]
    pub fn with_trust(mut self, trust: ProviderTrust) -> Self {
        self.trust = trust;
        self
    }

    /// Append a required capability (chainable).
    #[must_use]
    pub fn with_requires(mut self, capability: CapabilityId) -> Self {
        self.requires.push(capability);
        self
    }

    /// Append an optional required capability (chainable).
    #[must_use]
    pub fn with_optional_requires(mut self, capability: CapabilityId) -> Self {
        self.optional_requires.push(capability);
        self
    }

    /// Append another provided capability (chainable). The
    /// constructor already includes the primary capability; use this
    /// when a single provider covers several.
    #[must_use]
    pub fn with_provides(mut self, capability: CapabilityId) -> Self {
        self.provides.push(capability);
        self
    }

    /// Set the version tag (chainable).
    #[must_use]
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// Insert a configuration key/value (chainable).
    #[must_use]
    pub fn with_configuration(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.configuration.insert(key.into(), value.into());
        self
    }
}

// ---------------------------------------------------------------------
// Provider registry
// ---------------------------------------------------------------------

/// In-memory `CapabilityId -> Vec<Provider>` map. Insertion order
/// within a capability's list is preserved; this matters because the
/// resolver's tie-break in Phase 5 uses insertion order as one of the
/// deterministic-selection axes.
///
/// No persistence and no indexing beyond `capability -> providers` —
/// the design intentionally keeps this as the dumbest possible thing.
#[derive(Debug, Default, Clone)]
pub struct ProviderRegistry {
    by_capability: BTreeMap<CapabilityId, Vec<Provider>>,
}

impl ProviderRegistry {
    /// Empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a provider under its `capability` field. The same
    /// provider (by `id`) can appear under several capabilities if it
    /// claims several — Phase 5's resolver treats each row
    /// independently.
    pub fn register(&mut self, provider: Provider) {
        self.by_capability
            .entry(provider.capability.clone())
            .or_default()
            .push(provider);
    }

    /// Providers registered for a capability, in insertion order.
    /// Returns an empty slice for capabilities that no provider claims.
    #[must_use]
    pub fn providers_for(&self, capability: &CapabilityId) -> &[Provider] {
        self.by_capability
            .get(capability)
            .map_or(&[], Vec::as_slice)
    }

    /// True iff at least one provider claims this capability.
    #[must_use]
    pub fn has_provider_for(&self, capability: &CapabilityId) -> bool {
        !self.providers_for(capability).is_empty()
    }

    /// Every capability that has at least one registered provider.
    #[must_use]
    pub fn capabilities(&self) -> Vec<CapabilityId> {
        self.by_capability.keys().cloned().collect()
    }

    /// Total number of `(capability, provider)` rows registered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_capability.values().map(Vec::len).sum()
    }

    /// True iff no providers have been registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_capability.values().all(Vec::is_empty)
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(id: &str) -> CapabilityId {
        CapabilityId::new(id).unwrap()
    }

    fn prov(id: &str, cap_id: &str, provenance: ProviderProvenance) -> Provider {
        Provider::new(ProviderId::new(id).unwrap(), cap(cap_id), provenance)
    }

    #[test]
    fn capability_id_rejects_empty_and_whitespace() {
        assert_eq!(CapabilityId::new(""), Err(CapabilityIdError::Empty));
        assert_eq!(CapabilityId::new("a b"), Err(CapabilityIdError::Whitespace));
        assert!(CapabilityId::new("crypto.sign").is_ok());
    }

    #[test]
    fn provider_id_shares_capability_id_rules() {
        assert_eq!(ProviderId::new(""), Err(CapabilityIdError::Empty));
        assert!(ProviderId::new("adapter-wasmtime").is_ok());
    }

    #[test]
    fn capability_builders_chain() {
        let c = Capability::new(cap("wasi.filesystem"))
            .with_version("0.2.0")
            .with_summary("WASI 0.2 filesystem surface")
            .with_tag("wasi")
            .with_tag("io");
        assert_eq!(c.version.as_deref(), Some("0.2.0"));
        assert_eq!(
            c.tags,
            alloc::vec![String::from("wasi"), String::from("io")]
        );
    }

    #[test]
    fn requirement_constructors_default_class() {
        assert_eq!(
            Requirement::required(cap("x")).class,
            RequirementClass::Required
        );
        assert_eq!(
            Requirement::preferred(cap("x")).class,
            RequirementClass::Preferred
        );
        assert_eq!(
            Requirement::optional(cap("x")).class,
            RequirementClass::Optional
        );
        assert_eq!(
            Requirement::forbidden(cap("x")).class,
            RequirementClass::Forbidden
        );

        let r = Requirement::required(cap("x")).with_policy("mode", "strict");
        assert_eq!(r.policy.get("mode").map(String::as_str), Some("strict"));
    }

    #[test]
    fn provider_trust_set_arithmetic() {
        let t = ProviderTrust::only(TrustProperty::HardwareBacked)
            .with(TrustProperty::Attestable)
            .with(TrustProperty::NonExtractableKey);
        assert!(t.contains(TrustProperty::HardwareBacked));
        assert!(t.contains(TrustProperty::Attestable));
        assert!(t.contains(TrustProperty::NonExtractableKey));
        assert!(!t.contains(TrustProperty::Ephemeral));
        assert!(!t.is_empty());
    }

    #[test]
    fn provider_registry_lookups() {
        let mut reg = ProviderRegistry::new();
        assert!(reg.is_empty());
        assert_eq!(reg.len(), 0);
        assert!(!reg.has_provider_for(&cap("component-model")));

        reg.register(prov(
            "adapter-wasmtime",
            "component-model",
            ProviderProvenance::RuntimeNative,
        ));
        reg.register(prov(
            "wasmcm-runtime-guest",
            "component-model",
            ProviderProvenance::Synthesized,
        ));
        reg.register(prov(
            "citadel-tpm",
            "crypto.sign",
            ProviderProvenance::HardwareBacked,
        ));

        let cm_providers = reg.providers_for(&cap("component-model"));
        assert_eq!(cm_providers.len(), 2);
        assert_eq!(cm_providers[0].id.as_str(), "adapter-wasmtime"); // insertion order
        assert_eq!(cm_providers[1].id.as_str(), "wasmcm-runtime-guest");
        assert_eq!(reg.len(), 3);

        let caps = reg.capabilities();
        assert!(caps.contains(&cap("component-model")));
        assert!(caps.contains(&cap("crypto.sign")));
    }

    #[test]
    fn provider_builders_populate_provides() {
        let p = Provider::new(
            ProviderId::new("citadel-tpm").unwrap(),
            cap("crypto.sign"),
            ProviderProvenance::HardwareBacked,
        )
        .with_trust(
            ProviderTrust::only(TrustProperty::HardwareBacked)
                .with(TrustProperty::NonExtractableKey),
        )
        .with_provides(cap("crypto.verify"))
        .with_requires(cap("hardware.tpm2"))
        .with_optional_requires(cap("crypto.random"))
        .with_version("0.1.0")
        .with_configuration("device", "/dev/tpm0");

        assert_eq!(p.provides.len(), 2);
        assert_eq!(p.requires[0].as_str(), "hardware.tpm2");
        assert_eq!(p.optional_requires[0].as_str(), "crypto.random");
        assert_eq!(p.version.as_deref(), Some("0.1.0"));
        assert_eq!(
            p.configuration.get("device").map(String::as_str),
            Some("/dev/tpm0")
        );
    }
}
