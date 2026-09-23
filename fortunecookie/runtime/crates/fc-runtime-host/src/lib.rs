//! ADR-0029 wasmos-native host bindings for the FortuneCookie
//! sibling packages the FC-0004 verifier world imports.
//!
//! Successor arc to the `wasmtime::component::bindgen!` invocation
//! in `fc-runtime-wasmtime-v48`. Each host trait defined here compiles
//! against nothing but wasmos-runtime-api primitives + the sibling
//! `fc-*` value crates — no `wasmtime::Store`, no bindgen-generated
//! resource wrappers, no `wasmtime::Result` in the signatures. A
//! caller wires the collection onto any wasmos runtime by chaining
//! each host's [`install_on`](GrantsHost::install_on) call.
//!
//! # Interfaces covered by this slice
//!
//! - [`fortunecookie:authorization/grants@0.1.0`](GrantsHost) —
//!   `list` and `grant-for`. Read-only view of the effective grants
//!   held by the caller's component instance (FC-0009).
//! - [`fortunecookie:broker/registry@0.1.0`](RegistryHost) —
//!   `list-interfaces` and `has`. Read-only reflection over the
//!   runtime's [`BrokerRegistry`](fc_broker_registry::BrokerRegistry)
//!   (FC-0015 § Migration path step 4).
//!
//! Subsequent slices in the arc will add
//! `fortunecookie:evidence/signatures`,
//! `fortunecookie:types/context` (the `ctx` resource with FC-0004's
//! self-name / cookie-id / delegation-chain / now / get / all /
//! config / log methods), and the marker `Host` impls for the
//! `fortunecookie:core/types` + `fortunecookie:types/types` shared
//! vocabulary packages.
//!
//! # Wire form
//!
//! The FC-0009 constraint variant uses `tuple<string, X>` payloads.
//! Following the [`fc-broker-attenuation-host`] precedent, each case
//! is represented here as a named-field record so the
//! `WitVariant` derive can classify it via the single-tuple case
//! shape. A future FC-0009 revision may align the WIT wire form to
//! records directly; until then, guests hitting these interfaces
//! through the wasmos path see the record shape.
//!
//! [`fc-broker-attenuation-host`]: https://docs.rs/fc-broker-attenuation-host

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::sync::Arc;

use fc_broker::{
    Constraint as BrokerConstraint, EffectiveGrant as BrokerEffectiveGrant,
    GrantProvenance as BrokerProvenance, InterfaceId as BrokerInterfaceId,
    SignerRef as BrokerSignerRef,
};
use fc_broker_registry::BrokerRegistry;
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, RuntimeResult, WitRecord, WitVariant,
};

// ═══════════════════════════════════════════════════════════════════════════
// Shared WIT records
// ═══════════════════════════════════════════════════════════════════════════

/// Canonical WIT identity of an interface. Mirrors the FC-0009
/// `interface-id` record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct InterfaceId {
    /// WIT namespace, e.g. `wasi`.
    pub namespace: String,
    /// WIT package, e.g. `filesystem`.
    pub package: String,
    /// WIT interface, e.g. `types`.
    pub interface: String,
    /// Semver-compatible version, e.g. `0.2.6`.
    pub version: String,
}

impl InterfaceId {
    fn from_broker(b: &BrokerInterfaceId) -> Self {
        Self {
            namespace: b.namespace.clone(),
            package: b.package.clone(),
            interface: b.interface.clone(),
            version: b.version.clone(),
        }
    }

    fn to_broker(&self) -> BrokerInterfaceId {
        BrokerInterfaceId::new(
            &self.namespace,
            &self.package,
            &self.interface,
            &self.version,
        )
    }
}

/// Reference to a principal that signed the cookie underlying a
/// grant. Mirrors the FC-0009 `signer-ref` record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct SignerRef {
    /// Signer scheme, e.g. `did:web`.
    pub kind: String,
    /// Scheme-specific identifier.
    pub value: String,
}

impl SignerRef {
    fn from_broker(b: &BrokerSignerRef) -> Self {
        Self {
            kind: b.kind.clone(),
            value: b.value.clone(),
        }
    }
}

/// Unforgeable provenance record attached to every effective grant.
/// Mirrors the FC-0009 `grant-provenance` record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct GrantProvenance {
    /// SHA-256 of the canonical manifest that produced this grant.
    /// Wire form is a byte string.
    pub cookie_id: Vec<u8>,
    /// Signers that endorsed the cookie carrying this grant.
    pub signers: Vec<SignerRef>,
    /// SHA-256 over the concatenated ancestor cookie ids. `None`
    /// when the cookie is not a delegate.
    pub delegation_chain: Option<Vec<u8>>,
    /// POSIX time (seconds since UNIX epoch) at which the grant
    /// was issued.
    pub issued_at: i64,
}

impl GrantProvenance {
    fn from_broker(b: &BrokerProvenance) -> Self {
        Self {
            cookie_id: b.cookie_id.to_vec(),
            signers: b.signers.iter().map(SignerRef::from_broker).collect(),
            delegation_chain: b.delegation_chain.map(|c| c.to_vec()),
            issued_at: b.issued_at,
        }
    }
}

/// Named-field payload for the `string-value` constraint case.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct StringConstraint {
    /// Constraint key.
    pub key: String,
    /// String value.
    pub value: String,
}

/// Named-field payload for `bytes-value`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct BytesConstraint {
    /// Constraint key.
    pub key: String,
    /// Opaque bytes.
    pub value: Vec<u8>,
}

/// Named-field payload for `integer-value`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct IntegerConstraint {
    /// Constraint key.
    pub key: String,
    /// Signed 64-bit value.
    pub value: i64,
}

/// Named-field payload for `boolean-value`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct BooleanConstraint {
    /// Constraint key.
    pub key: String,
    /// Boolean value.
    pub value: bool,
}

/// Named-field payload for `list-string-value`.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct ListStringConstraint {
    /// Constraint key.
    pub key: String,
    /// Ordered list of string values.
    pub value: Vec<String>,
}

/// Typed constraint payload — mirrors the FC-0009 constraint variant.
/// Each case wraps a named-field payload record so the wasmos
/// classifier can handle it via the `WitVariant` single-tuple shape.
#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum Constraint {
    /// `key: string`, `value: string`.
    StringValue(StringConstraint),
    /// `key: string`, `value: list<u8>`.
    BytesValue(BytesConstraint),
    /// `key: string`, `value: s64`.
    IntegerValue(IntegerConstraint),
    /// `key: string`, `value: bool`.
    BooleanValue(BooleanConstraint),
    /// `key: string`, `value: list<string>`.
    ListStringValue(ListStringConstraint),
}

impl Constraint {
    fn from_broker(b: &BrokerConstraint) -> Self {
        match b {
            BrokerConstraint::StringValue(k, v) => Constraint::StringValue(StringConstraint {
                key: k.clone(),
                value: v.clone(),
            }),
            BrokerConstraint::BytesValue(k, v) => Constraint::BytesValue(BytesConstraint {
                key: k.clone(),
                value: v.clone(),
            }),
            BrokerConstraint::IntegerValue(k, v) => Constraint::IntegerValue(IntegerConstraint {
                key: k.clone(),
                value: *v,
            }),
            BrokerConstraint::BooleanValue(k, v) => Constraint::BooleanValue(BooleanConstraint {
                key: k.clone(),
                value: *v,
            }),
            BrokerConstraint::ListStringValue(k, v) => {
                Constraint::ListStringValue(ListStringConstraint {
                    key: k.clone(),
                    value: v.clone(),
                })
            }
        }
    }
}

/// A grant description as materialised by the broker after host-side
/// attenuation. Mirrors the FC-0009 `effective-grant` record.
#[derive(Debug, Clone, PartialEq, Eq, WitRecord)]
pub struct EffectiveGrant {
    /// The WIT interface the grant covers.
    pub interface: InterfaceId,
    /// Optional resource class within the interface.
    pub resource: Option<String>,
    /// The operations authorised by this grant.
    pub operations: Vec<String>,
    /// The constraints narrowing the grant.
    pub constraints: Vec<Constraint>,
    /// Optional POSIX-time expiry.
    pub expires_at: Option<i64>,
    /// Unforgeable provenance attached by the runtime.
    pub provenance: GrantProvenance,
}

impl EffectiveGrant {
    fn from_broker(b: &BrokerEffectiveGrant) -> Self {
        Self {
            interface: InterfaceId::from_broker(&b.interface),
            resource: b.resource.clone(),
            operations: b.operations.clone(),
            constraints: b.constraints.iter().map(Constraint::from_broker).collect(),
            expires_at: b.expires_at,
            provenance: GrantProvenance::from_broker(&b.provenance),
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// fortunecookie:authorization/grants@0.1.0
// ═══════════════════════════════════════════════════════════════════════════

/// Canonical wasmos interface identity — matches the WIT path.
pub const GRANTS_INTERFACE_NAME: &str = "fortunecookie:authorization/grants@0.1.0";

/// Host-side state for the `grants` interface.
///
/// Wraps the per-verification effective grant set the executor's
/// [`fc_runtime::GrantProvider`] returned for the current cookie id.
/// The set is immutable for the lifetime of the host — a fresh
/// [`GrantsHost`] is constructed for each verification.
#[derive(Debug, Clone)]
pub struct GrantsHost {
    grants: Arc<Vec<BrokerEffectiveGrant>>,
}

impl GrantsHost {
    /// Wrap `grants` in a fresh host.
    #[must_use]
    pub fn new(grants: Vec<BrokerEffectiveGrant>) -> Self {
        Self {
            grants: Arc::new(grants),
        }
    }

    /// Wrap an empty grant set. Convenient default when no
    /// [`fc_runtime::GrantProvider`] is configured.
    #[must_use]
    pub fn empty() -> Self {
        Self::new(Vec::new())
    }

    /// Access the underlying broker-typed grants (host code path).
    #[must_use]
    pub fn grants(&self) -> &[BrokerEffectiveGrant] {
        &self.grants
    }

    /// Register `self` on `imports` under [`GRANTS_INTERFACE_NAME`].
    /// Returns the updated `HostImports` for chained-registration
    /// style (see [`wasmos_runtime_api::HostImports::register_sync`]).
    #[must_use]
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(GRANTS_INTERFACE_NAME, self)
    }
}

#[host_iface(sync)]
impl GrantsHost {
    /// `list() -> list<effective-grant>`.
    #[method("list")]
    fn list(&self, _ctx: &mut HostCallContext<'_>) -> RuntimeResult<Vec<EffectiveGrant>> {
        Ok(self.grants.iter().map(EffectiveGrant::from_broker).collect())
    }

    /// `grant-for(iface: interface-id) -> option<effective-grant>`.
    #[method("grant-for")]
    fn grant_for(
        &self,
        _ctx: &mut HostCallContext<'_>,
        iface: InterfaceId,
    ) -> RuntimeResult<Option<EffectiveGrant>> {
        let needle = iface.to_broker();
        let hit = self
            .grants
            .iter()
            .find(|g| g.interface == needle)
            .map(EffectiveGrant::from_broker);
        Ok(hit)
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// fortunecookie:broker/registry@0.1.0
// ═══════════════════════════════════════════════════════════════════════════

/// Canonical wasmos interface identity for the FC-0015 registry
/// reflection interface.
pub const REGISTRY_INTERFACE_NAME: &str = "fortunecookie:broker/registry@0.1.0";

/// Host-side state for the `registry` interface.
///
/// Wraps an [`Arc<BrokerRegistry>`] — the shared, immutable-after-
/// startup index the runtime uses to route capability materialisation.
/// `list-interfaces` and `has` are cheap lookups against the same
/// underlying map [`BrokerRegistry`] itself exposes.
#[derive(Clone)]
pub struct RegistryHost {
    registry: Arc<BrokerRegistry>,
}

impl std::fmt::Debug for RegistryHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryHost")
            .field("interfaces", &self.registry.known_interfaces().len())
            .finish()
    }
}

impl RegistryHost {
    /// Wrap `registry` in a fresh host.
    #[must_use]
    pub fn new(registry: Arc<BrokerRegistry>) -> Self {
        Self { registry }
    }

    /// Register `self` on `imports` under
    /// [`REGISTRY_INTERFACE_NAME`].
    #[must_use]
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(REGISTRY_INTERFACE_NAME, self)
    }
}

#[host_iface(sync)]
impl RegistryHost {
    /// `list-interfaces() -> list<interface-id>`.
    #[method("list-interfaces")]
    fn list_interfaces(
        &self,
        _ctx: &mut HostCallContext<'_>,
    ) -> RuntimeResult<Vec<InterfaceId>> {
        Ok(self
            .registry
            .known_interfaces()
            .iter()
            .map(InterfaceId::from_broker)
            .collect())
    }

    /// `has(iface: interface-id) -> bool`.
    #[method("has")]
    fn has(
        &self,
        _ctx: &mut HostCallContext<'_>,
        iface: InterfaceId,
    ) -> RuntimeResult<bool> {
        let needle = iface.to_broker();
        Ok(self.registry.get(&needle).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_interface_name_pins_the_fc_0009_version() {
        assert_eq!(
            GRANTS_INTERFACE_NAME,
            "fortunecookie:authorization/grants@0.1.0"
        );
    }

    #[test]
    fn registry_interface_name_pins_the_fc_0015_version() {
        assert_eq!(REGISTRY_INTERFACE_NAME, "fortunecookie:broker/registry@0.1.0");
    }

    #[test]
    fn grants_host_starts_empty() {
        let host = GrantsHost::empty();
        assert!(host.grants().is_empty());
    }

    #[test]
    fn constraint_round_trips_through_broker_shape() {
        // String
        let s = BrokerConstraint::StringValue("k".into(), "v".into());
        let wit = Constraint::from_broker(&s);
        match wit {
            Constraint::StringValue(p) => {
                assert_eq!(p.key, "k");
                assert_eq!(p.value, "v");
            }
            other => panic!("expected StringValue, got {other:?}"),
        }
        // Integer
        let i = BrokerConstraint::IntegerValue("n".into(), 42);
        match Constraint::from_broker(&i) {
            Constraint::IntegerValue(p) => {
                assert_eq!(p.key, "n");
                assert_eq!(p.value, 42);
            }
            other => panic!("expected IntegerValue, got {other:?}"),
        }
    }

    #[test]
    fn interface_id_round_trips() {
        let broker = BrokerInterfaceId::new("wasi", "filesystem", "types", "0.2.6");
        let wit = InterfaceId::from_broker(&broker);
        assert_eq!(wit.namespace, "wasi");
        assert_eq!(wit.package, "filesystem");
        let back = wit.to_broker();
        assert_eq!(back.canonical(), "wasi:filesystem/types@0.2.6");
    }
}
