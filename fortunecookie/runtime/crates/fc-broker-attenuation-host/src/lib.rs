//! ADR-0029 wasmos-native host binding for
//! `fortunecookie:broker/attenuation-broker@0.1.0`.
//!
//! Replaces the `wasmtime::component::bindgen!` site in the sibling
//! `fc-broker-attenuation-wasmtime` crate. The host trait a
//! consumer writes to satisfy the `attenuate` import compiles
//! against nothing but this crate's types + wasmos-runtime-api —
//! no `wasmtime::Store`, no generated resource wrappers, no
//! `wasmtime::Result`. A caller wires the host onto any wasmos
//! runtime (v48, edge, WAMR, browser) by calling
//! [`AttenuationBrokerHost::install_on`] on a
//! [`wasmos_runtime_api::HostImports`].
//!
//! # Cross-crate positioning
//!
//! - [`fc_broker::Constraint`] is the pure-Rust constraint the
//!   `attenuate` argument list lifts to;
//! - [`fc_broker_attenuation::AttenuationBroker`] is the pure-Rust
//!   broker whose `attenuate` this crate calls into.
//!
//! # Wire form
//!
//! The WIT interface's `tuple<string, X>` payloads on the
//! `constraint` variant are represented here as named-field
//! records — `WitVariant` derive currently classifies unit,
//! single-tuple, and named-struct cases; a bare `(String, X)`
//! two-tuple is not one of them. A follow-on WIT revision aligns
//! the wire form to the record shape (`record { key, value }`);
//! until that lands, this crate's `Constraint` is the canonical
//! wasmos-side shape and any guest built against the older
//! two-tuple WIT talks to the `-wasmtime` crate instead.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fc_broker::Constraint as BrokerConstraint;
use fc_broker_attenuation::{
    AttenuationBroker, AttenuationError as BrokerAttenuationError, ScopeHint as BrokerScopeHint,
};
use thiserror::Error;
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, RuntimeError, RuntimeResult, WitEnum, WitRecord,
    WitVariant,
};

/// Canonical wasmos interface identity — matches the WIT
/// package+interface path `fortunecookie:broker/attenuation-broker`
/// with the FC-0011 version tag. Consumers building bespoke
/// `HostImports` compositions reference this string.
pub const INTERFACE_NAME: &str = "fortunecookie:broker/attenuation-broker@0.1.0";

// ─── WIT type ports ─────────────────────────────────────────────

/// Named-field payload for the `string-value` case of
/// [`Constraint`]. Deriving `WitRecord` lets the classifier
/// auto-marshal it as `Value::Record { … }`.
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
    /// Bool value.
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

/// Typed constraint payload — mirrors the FC-0009 constraint
/// variant. Each case wraps a named-field payload record so the
/// wasmos classifier can handle it via the WitVariant single-tuple
/// case shape.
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
    fn into_broker(self) -> BrokerConstraint {
        match self {
            Constraint::StringValue(p) => BrokerConstraint::StringValue(p.key, p.value),
            Constraint::BytesValue(p) => BrokerConstraint::BytesValue(p.key, p.value),
            Constraint::IntegerValue(p) => BrokerConstraint::IntegerValue(p.key, p.value),
            Constraint::BooleanValue(p) => BrokerConstraint::BooleanValue(p.key, p.value),
            Constraint::ListStringValue(p) => BrokerConstraint::ListStringValue(p.key, p.value),
        }
    }
}

/// Hint at what the child cookie is for. Mirrors WIT
/// `scope-hint`. A `WitEnum` derive gives auto-kebab-cased case
/// names (`in-graph`, `same-host`, `cross-host`, `offline`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum ScopeHint {
    /// Sub-tool in the same execution graph.
    InGraph,
    /// Sibling cell on the same host.
    SameHost,
    /// Sibling cell on a different host.
    CrossHost,
    /// Stored / transported / used out-of-band.
    Offline,
}

impl ScopeHint {
    fn into_broker(self) -> BrokerScopeHint {
        match self {
            ScopeHint::InGraph => BrokerScopeHint::InGraph,
            ScopeHint::SameHost => BrokerScopeHint::SameHost,
            ScopeHint::CrossHost => BrokerScopeHint::CrossHost,
            ScopeHint::Offline => BrokerScopeHint::Offline,
        }
    }
}

/// Failure modes for `attenuate`. Mirrors the WIT variant.
#[derive(Debug, Clone, PartialEq, Eq, WitVariant)]
pub enum AttenuationError {
    /// Parent's delegate role refused this attenuation.
    ParentNotPermitted(String),
    /// No broker impl available for the requested scope hint.
    StrategyUnavailable(ScopeHint),
    /// The proposed attenuation would grant more than the parent.
    NonMonotone(String),
    /// Parent expired at the given POSIX timestamp.
    ParentExpired(i64),
    /// Parent appears in a live revocation set.
    ParentRevoked(String),
    /// Opaque broker-internal error.
    BrokerError(String),
}

// ─── Host state ────────────────────────────────────────────────

/// Host-side state for the attenuation-broker interface.
///
/// Owns the pure-Rust [`AttenuationBroker`] and a per-instance
/// map of parent envelopes keyed by cookie id. Guests naming a
/// parent by cookie id resolve through this map — the broker
/// never sees a guest-supplied envelope directly.
pub struct AttenuationBrokerHost {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    broker: Arc<AttenuationBroker>,
    parents: HashMap<[u8; 32], Vec<u8>>,
}

impl AttenuationBrokerHost {
    /// Wrap `broker` in a fresh host. No parents are registered —
    /// call [`Self::register_parent`] for each one the guest is
    /// allowed to attenuate.
    pub fn new(broker: AttenuationBroker) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                broker: Arc::new(broker),
                parents: HashMap::new(),
            })),
        }
    }

    /// Register a parent envelope. Returns the parent's cookie id
    /// (SHA-256 of the canonical manifest) so callers can hand
    /// the same bytes to guests via a separate channel.
    ///
    /// # Errors
    ///
    /// [`HostSetupError::BadParentEnvelope`] when the bytes do not
    /// frame a well-formed `.fc` envelope.
    pub fn register_parent(&self, envelope: Vec<u8>) -> Result<[u8; 32], HostSetupError> {
        let env = fc_artifact::Envelope::parse(&envelope)
            .map_err(|e| HostSetupError::BadParentEnvelope(e.to_string()))?;
        let table = fc_signature::SignatureTable::parse(&env.cose_sign_bytes)
            .map_err(|e| HostSetupError::BadParentEnvelope(e.to_string()))?;
        // Cookie id = SHA-256 of the canonical manifest payload (FC-0003
        // § Cookie identity). The signature table's `payload` field is
        // exactly those bytes.
        use sha2::Digest;
        let mut hasher = sha2::Sha256::new();
        hasher.update(&table.payload);
        let cookie_id: [u8; 32] = hasher.finalize().into();
        let mut guard = self.inner.lock().expect("attenuation host mutex poisoned");
        guard.parents.insert(cookie_id, envelope);
        Ok(cookie_id)
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    /// Returns the updated `HostImports` for the standard
    /// chained-registration style. See
    /// [`wasmos_runtime_api::HostImports::register_sync`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

/// Errors surfaced from [`AttenuationBrokerHost::register_parent`].
///
/// Distinct from the WIT-facing [`AttenuationError`] because
/// registration is a host-side setup step, not a guest-observable
/// operation.
#[derive(Debug, Error)]
pub enum HostSetupError {
    /// The bytes do not frame a well-formed `.fc` envelope.
    #[error("bad parent envelope: {0}")]
    BadParentEnvelope(String),
}

// ─── #[host_iface(sync)] — the wasmos-native lift ──────────────

#[host_iface(sync)]
impl AttenuationBrokerHost {
    /// `attenuate(parent, additional-constraints, scope-hint) ->
    ///  result<list<u8>, attenuation-error>`.
    fn attenuate(
        &self,
        _ctx: &mut HostCallContext<'_>,
        parent: Vec<u8>,
        additional_constraints: Vec<Constraint>,
        scope_hint: ScopeHint,
    ) -> RuntimeResult<Result<Vec<u8>, AttenuationError>> {
        let cookie_id: [u8; 32] = match parent.as_slice().try_into() {
            Ok(id) => id,
            Err(_) => {
                return Ok(Err(AttenuationError::BrokerError(format!(
                    "cookie-id must be 32 bytes, got {}",
                    parent.len()
                ))));
            }
        };
        let (broker, envelope) = {
            let guard = self.inner.lock().expect("attenuation host mutex poisoned");
            let Some(env) = guard.parents.get(&cookie_id) else {
                return Ok(Err(AttenuationError::ParentNotPermitted(format!(
                    "no parent envelope registered for id {}",
                    hex(&cookie_id)
                ))));
            };
            (Arc::clone(&guard.broker), env.clone())
        };
        let constraints: Vec<BrokerConstraint> = additional_constraints
            .into_iter()
            .map(Constraint::into_broker)
            .collect();
        let hint = scope_hint.into_broker();
        let hint_for_error = scope_hint;
        match broker.attenuate(&envelope, &constraints, hint) {
            Ok(bytes) => Ok(Ok(bytes)),
            Err(e) => Ok(Err(lift_broker_error(e, hint_for_error))),
        }
    }
}

fn lift_broker_error(err: BrokerAttenuationError, hint: ScopeHint) -> AttenuationError {
    match err {
        BrokerAttenuationError::ParentVerifyFailed(msg) => {
            AttenuationError::BrokerError(format!("parent verify failed: {msg}"))
        }
        BrokerAttenuationError::ParentHasNoGrant(msg) => {
            AttenuationError::ParentNotPermitted(msg.into())
        }
        BrokerAttenuationError::NonMonotone(msg) => AttenuationError::NonMonotone(msg),
        BrokerAttenuationError::NonMonotoneConstraint(e) => {
            AttenuationError::NonMonotone(e.to_string())
        }
        BrokerAttenuationError::Expired { expires, .. } => AttenuationError::ParentExpired(expires),
        BrokerAttenuationError::SignFailed(msg) => {
            AttenuationError::BrokerError(format!("sign failed: {msg}"))
        }
        BrokerAttenuationError::WrongScope(_) => AttenuationError::StrategyUnavailable(hint),
        BrokerAttenuationError::BrokerInternal(msg) => AttenuationError::BrokerError(msg),
        BrokerAttenuationError::HashBoundNarrowing { parent_hash } => {
            AttenuationError::NonMonotone(format!(
                "hash-bound parent (operation_hash={:?}) refuses further narrowing",
                parent_hash.0
            ))
        }
    }
}

// Squash a clippy warning: RuntimeError is imported for the
// method signature via RuntimeResult, but the host-iface macro
// doesn't materialise a direct RuntimeError use in this file.
#[allow(dead_code)]
fn _touch_runtime_error(_: RuntimeError) {}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constraint_string_value_round_trips_through_broker_view() {
        let c = Constraint::StringValue(StringConstraint {
            key: "root".into(),
            value: "/allowed".into(),
        });
        assert_eq!(
            c.into_broker(),
            BrokerConstraint::StringValue("root".into(), "/allowed".into())
        );
    }

    #[test]
    fn constraint_list_string_value_round_trips_through_broker_view() {
        let c = Constraint::ListStringValue(ListStringConstraint {
            key: "operations".into(),
            value: vec!["read".into(), "stat".into()],
        });
        assert_eq!(
            c.into_broker(),
            BrokerConstraint::ListStringValue(
                "operations".into(),
                vec!["read".into(), "stat".into()]
            )
        );
    }

    #[test]
    fn scope_hint_variants_round_trip() {
        for (host, broker) in [
            (ScopeHint::InGraph, BrokerScopeHint::InGraph),
            (ScopeHint::SameHost, BrokerScopeHint::SameHost),
            (ScopeHint::CrossHost, BrokerScopeHint::CrossHost),
            (ScopeHint::Offline, BrokerScopeHint::Offline),
        ] {
            assert_eq!(host.into_broker(), broker);
        }
    }

    #[test]
    fn interface_name_pins_the_fc_0011_version() {
        // Downstream `HostImports` consumers key on this exact
        // string; a rename here is a wire-form break.
        assert_eq!(
            INTERFACE_NAME,
            "fortunecookie:broker/attenuation-broker@0.1.0"
        );
    }
}
