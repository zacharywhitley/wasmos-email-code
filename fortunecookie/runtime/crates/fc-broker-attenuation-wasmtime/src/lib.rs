//! FortuneCookie attenuation broker — wasmtime host binding.
//!
//! Normative references:
//!
//! - FC-0007 — Attenuation by Composition.
//! - FC-0010 — Runtime Capability Broker. This crate wraps
//!   [`fc_broker_attenuation::AttenuationBroker`] (the pure-Rust
//!   broker) in the wasmtime component-model plumbing a guest actually
//!   calls.
//! - `wit/broker/attenuation-broker.wit` — the first-draft WIT this
//!   crate implements. The crate-local copy at `wit/attenuation-broker.wit`
//!   is kept structurally in sync with the upstream file.
//!
//! # Scope
//!
//! The public WIT facade is a single free function — `attenuate` —
//! that takes a parent cookie id (as `list<u8>`), a list of additional
//! constraints, and a scope hint, and returns either the child
//! envelope bytes or a typed error. The parent envelope itself lives
//! entirely on the host: guests never see the raw parent bytes, and
//! the broker's signing material stays inside
//! [`AttenuationBrokerHost`] where it belongs.
//!
//! # Cross-crate positioning
//!
//! - [`fc_broker`] provides the [`fc_broker::Constraint`] value type
//!   the WIT `constraint` variant lifts / lowers to.
//! - [`fc_broker_attenuation`] is the pure-Rust broker whose
//!   [`AttenuationBroker::attenuate`] this crate calls into.
//! - The generated host trait is registered with a
//!   [`wasmtime::component::Linker`] the same way
//!   `fc-broker-fs-wasmtime` does; both crates share the "one
//!   HasData marker per broker" pattern.
//!
//! [`AttenuationBroker::attenuate`]: fc_broker_attenuation::AttenuationBroker::attenuate

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use fc_broker::Constraint;
use fc_broker_attenuation::{AttenuationBroker, AttenuationError, ScopeHint};
use thiserror::Error;
use wasmtime::component::{HasData, Linker};

// ---------------------------------------------------------------------------
// Generated bindings — the fortunecookie:broker world.
// ---------------------------------------------------------------------------

// bindgen! renders the WIT interface into a tree of modules, traits,
// and enum types. The crate-level `#![deny(missing_docs)]` would fault
// each one; wrapping the expansion in a private module lets us
// `#[allow(missing_docs)]` the generated surface once.
#[allow(missing_docs)]
mod generated {
    wasmtime::component::bindgen!({
        world: "attenuation-broker-guest",
        path: "wit",
        // Every host import may fail — the parent might be unknown, the
        // signer might refuse, etc. Mark imports trappable so the
        // generated trait signatures use `wasmtime::Result<T>`.
        imports: { default: trappable },
    });
}

use generated::fortunecookie::broker::attenuation_broker as wit_ab;

pub use generated::fortunecookie::broker::attenuation_broker::{
    AttenuationError as WitAttenuationError, Constraint as WitConstraint, ScopeHint as WitScopeHint,
};
pub use generated::AttenuationBrokerGuest;

// ---------------------------------------------------------------------------
// AttenuationBrokerHost.
// ---------------------------------------------------------------------------

/// Host state for the `fortunecookie:broker/attenuation-broker` interface.
///
/// Embedders keep one of these in their [`wasmtime::Store`] data and
/// route the bindgen-generated trait implementations at it via
/// [`AttenuationBrokerContext`]. The host pre-registers parent envelopes
/// with [`Self::register_parent`]; guest calls to `attenuate` name a
/// parent by its cookie id, and the host looks it up in the local map
/// before handing bytes and constraints to
/// [`AttenuationBroker::attenuate`].
///
/// # Why not a `ParentSource`?
///
/// The pure-Rust broker verifies the parent through a
/// [`fc_verify::Verifier`] which already carries its own
/// [`fc_verify::ParentSource`] hook. For the wasmtime facade a small
/// per-store `HashMap<cookie_id, envelope_bytes>` is enough — it
/// keeps the guest ABI simple (no I/O trap surface for parent
/// resolution) and mirrors the "template" pattern
/// `fc-broker-fs-wasmtime` uses for provisioned directories.
pub struct AttenuationBrokerHost {
    /// The pure-Rust broker doing the actual work. Shared behind an
    /// [`Arc`] so cheap cloning into a per-call handle is possible; the
    /// broker is `Send + Sync` when its inner signer is.
    broker: Arc<AttenuationBroker>,
    /// Parent envelopes keyed by their 32-byte cookie id (the same
    /// SHA-256 the WIT interface passes over the wire as `list<u8>`).
    parents: HashMap<[u8; 32], Vec<u8>>,
}

impl fmt::Debug for AttenuationBrokerHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttenuationBrokerHost")
            .field("parents", &self.parents.len())
            .finish_non_exhaustive()
    }
}

impl AttenuationBrokerHost {
    /// Construct a fresh host wrapping `broker`. No parents are
    /// registered — call [`Self::register_parent`] for each one the
    /// guest is allowed to attenuate.
    pub fn new(broker: AttenuationBroker) -> Self {
        Self {
            broker: Arc::new(broker),
            parents: HashMap::new(),
        }
    }

    /// Register a parent envelope. Returns the parent's cookie id (the
    /// SHA-256 of its canonical manifest) so callers can hand the same
    /// bytes to guests via a separate channel.
    ///
    /// # Errors
    ///
    /// [`AttenuationBrokerError::BadParentEnvelope`] if the bytes do
    /// not frame a well-formed `.fc` envelope, or if the embedded
    /// signature table cannot be parsed. This is a host-side sanity
    /// check — the broker will re-verify the envelope on every call
    /// under its configured trust policy.
    pub fn register_parent(
        &mut self,
        envelope: Vec<u8>,
    ) -> Result<[u8; 32], AttenuationBrokerError> {
        let env = fc_artifact::Envelope::parse(&envelope)
            .map_err(|e| AttenuationBrokerError::BadParentEnvelope(e.to_string()))?;
        let table = fc_signature::SignatureTable::parse(&env.cose_sign_bytes)
            .map_err(|e| AttenuationBrokerError::BadParentEnvelope(e.to_string()))?;
        // cookie id = SHA-256 of the canonical manifest payload; the
        // signature table's `payload` field is exactly those bytes.
        let mut hasher = sha2::Sha256::new();
        use sha2::Digest;
        hasher.update(&table.payload);
        let id: [u8; 32] = hasher.finalize().into();
        self.parents.insert(id, envelope);
        Ok(id)
    }

    /// Number of parents currently registered.
    pub fn parent_count(&self) -> usize {
        self.parents.len()
    }

    /// The underlying broker.
    pub fn broker(&self) -> &AttenuationBroker {
        &self.broker
    }
}

// ---------------------------------------------------------------------------
// AttenuationBrokerContext + HasData plumbing.
// ---------------------------------------------------------------------------

/// Trait an embedder's store-data type implements to route the
/// generated host-trait implementations at their
/// [`AttenuationBrokerHost`].
///
/// The blanket impl on [`AttenuationBrokerHost`] itself lets test code
/// use `Store<AttenuationBrokerHost>` directly; embedders that
/// aggregate several host modules implement this trait on their own
/// state struct.
pub trait AttenuationBrokerContext: Send + 'static {
    /// Return a mutable borrow of the [`AttenuationBrokerHost`] living
    /// inside the store's data.
    fn attenuation_host(&mut self) -> &mut AttenuationBrokerHost;
}

impl AttenuationBrokerContext for AttenuationBrokerHost {
    fn attenuation_host(&mut self) -> &mut AttenuationBrokerHost {
        self
    }
}

// HasData marker so the bindgen-generated `add_to_linker` can lift a
// `&mut T` (the store's data) down to a `&mut AttenuationBrokerHost`.
struct AttenuationBrokerData;

impl HasData for AttenuationBrokerData {
    type Data<'a> = &'a mut AttenuationBrokerHost;
}

// ---------------------------------------------------------------------------
// Errors.
// ---------------------------------------------------------------------------

/// Errors surfaced by [`add_to_linker`] and
/// [`AttenuationBrokerHost::register_parent`].
///
/// Runtime attenuation failures reach the guest through the WIT
/// `attenuation-error` variant instead — this type only covers
/// host-side plumbing failures.
#[derive(Debug, Error)]
pub enum AttenuationBrokerError {
    /// The wasmtime linker refused a host-function registration. The
    /// payload is wasmtime's rendered diagnostic.
    #[error("wasmtime linker: {0}")]
    Wasmtime(String),

    /// The bytes handed to [`AttenuationBrokerHost::register_parent`]
    /// did not frame a well-formed `.fc` envelope.
    #[error("bad parent envelope: {0}")]
    BadParentEnvelope(String),
}

/// Attach the `fortunecookie:broker/attenuation-broker` interface to
/// `linker`.
///
/// The embedder supplies a store-data type `T` that carries an
/// [`AttenuationBrokerHost`] and implements
/// [`AttenuationBrokerContext`]. The generated host-trait implementations
/// then reach the shared host state via
/// [`AttenuationBrokerContext::attenuation_host`].
///
/// # Errors
///
/// [`AttenuationBrokerError::Wasmtime`] if the linker refuses the host
/// registration — usually because of a name collision with an
/// already-added interface.
pub fn add_to_linker<T: AttenuationBrokerContext>(
    linker: &mut Linker<T>,
) -> Result<(), AttenuationBrokerError> {
    wit_ab::add_to_linker::<T, AttenuationBrokerData>(linker, |t| t.attenuation_host())
        .map_err(|e| AttenuationBrokerError::Wasmtime(e.to_string()))
}

// ---------------------------------------------------------------------------
// Value bridges: WIT constraint <-> fc_broker::Constraint,
//                WIT scope-hint <-> fc_broker_attenuation::ScopeHint,
//                fc_broker_attenuation::AttenuationError <-> WIT variant.
// ---------------------------------------------------------------------------

fn constraint_from_wit(c: WitConstraint) -> Constraint {
    // The WIT variant carries `tuple<string, X>` per case; bindgen
    // renders each tuple as a Rust `(String, X)`. Splitting is a
    // one-liner in every arm.
    match c {
        WitConstraint::StringValue((k, v)) => Constraint::StringValue(k, v),
        WitConstraint::BytesValue((k, v)) => Constraint::BytesValue(k, v),
        WitConstraint::IntegerValue((k, v)) => Constraint::IntegerValue(k, v),
        WitConstraint::BooleanValue((k, v)) => Constraint::BooleanValue(k, v),
        WitConstraint::ListStringValue((k, v)) => Constraint::ListStringValue(k, v),
    }
}

fn scope_hint_from_wit(h: WitScopeHint) -> ScopeHint {
    match h {
        WitScopeHint::InGraph => ScopeHint::InGraph,
        WitScopeHint::SameHost => ScopeHint::SameHost,
        WitScopeHint::CrossHost => ScopeHint::CrossHost,
        WitScopeHint::Offline => ScopeHint::Offline,
    }
}

fn attenuation_error_to_wit(err: AttenuationError, hint: WitScopeHint) -> WitAttenuationError {
    match err {
        // No revocation model in the first-draft implementation; parent
        // verification failures map to broker-error. A follow-on that
        // wires up `.fcrev` per FC-0013 will grow this arm.
        AttenuationError::ParentVerifyFailed(msg) => {
            WitAttenuationError::BrokerError(format!("parent verify failed: {msg}"))
        }
        AttenuationError::ParentHasNoGrant(msg) => {
            WitAttenuationError::ParentNotPermitted(msg.into())
        }
        AttenuationError::NonMonotone(msg) => WitAttenuationError::NonMonotone(msg),
        // Structured narrowing rejection from `fc_constraints`. The WIT
        // `non-monotone` case carries a single `string`, so lower via
        // `Display` — which for `NonMonotoneConstraint` delegates to the
        // wrapped `NarrowingError` and preserves the same operator-legible
        // message earlier bindings emitted before the variant was split.
        AttenuationError::NonMonotoneConstraint(e) => {
            WitAttenuationError::NonMonotone(e.to_string())
        }
        AttenuationError::Expired { expires, .. } => WitAttenuationError::ParentExpired(expires),
        AttenuationError::SignFailed(msg) => {
            WitAttenuationError::BrokerError(format!("sign failed: {msg}"))
        }
        // `WrongScope` never fires in this crate today, but reserve
        // the strategy-unavailable arm for it so a future signing
        // strategy shift has a landing case.
        AttenuationError::WrongScope(_) => WitAttenuationError::StrategyUnavailable(hint),
        AttenuationError::BrokerInternal(msg) => WitAttenuationError::BrokerError(msg),
        // FC-0029 §33: a hash-bound parent capability cannot be
        // narrowed further. Lower onto NonMonotone with a
        // machine-parseable prefix so downstream tooling can
        // distinguish this class of refusal without introducing a
        // new WIT variant.
        AttenuationError::HashBoundNarrowing { parent_hash } => {
            WitAttenuationError::NonMonotone(format!(
                "hash-bound parent (operation_hash={:?}) refuses further narrowing",
                parent_hash.0
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Host trait implementation.
// ---------------------------------------------------------------------------

impl wit_ab::Host for &mut AttenuationBrokerHost {
    fn attenuate(
        &mut self,
        parent: Vec<u8>,
        additional_constraints: Vec<WitConstraint>,
        scope_hint: WitScopeHint,
    ) -> wasmtime::Result<Result<Vec<u8>, WitAttenuationError>> {
        // Turn the WIT cookie-id (list<u8>) into a fixed 32-byte
        // digest. Any other length is a malformed call — surface it as
        // broker-error rather than trapping.
        let cookie_id: [u8; 32] = match parent.as_slice().try_into() {
            Ok(id) => id,
            Err(_) => {
                return Ok(Err(WitAttenuationError::BrokerError(format!(
                    "cookie-id must be 32 bytes, got {}",
                    parent.len()
                ))));
            }
        };
        let Some(envelope) = self.parents.get(&cookie_id) else {
            return Ok(Err(WitAttenuationError::ParentNotPermitted(format!(
                "no parent envelope registered for id {}",
                hex(&cookie_id)
            ))));
        };
        let envelope = envelope.clone();
        let constraints: Vec<Constraint> = additional_constraints
            .into_iter()
            .map(constraint_from_wit)
            .collect();
        let hint = scope_hint_from_wit(scope_hint);
        match self.broker.attenuate(&envelope, &constraints, hint) {
            Ok(bytes) => Ok(Ok(bytes)),
            Err(e) => Ok(Err(attenuation_error_to_wit(e, scope_hint))),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
