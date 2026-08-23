//! Signer trait and Phase-7 provider selection helper.
//!
//! The concrete-signer seam the audit log / secure logger consumes.
//! Phase 7 produces provider metadata; the embedder shim instantiates
//! the corresponding TPM / PKCS#11 / software signer and hands it to
//! the Phase-9.1 / 9.2 constructors as a `Box<dyn Signer>`.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use wasmos_capability::{CapabilityId, Provider, ProviderRegistry};

/// Categorical failure surface for a [`Signer`] backend.
///
/// Kept as a single struct with a message field rather than a rich
/// enum: the concrete signer lives outside this crate (the embedder
/// shim wraps citadel/fortunecookie/software backends), so the
/// vocabulary of failure modes is the backend's to define. Callers
/// that need a class-of-failure discriminator wrap this string with
/// their own taxonomy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignerError {
    /// Human-readable diagnostic. Included verbatim in the audit-log
    /// record when signing fails and the driver records a downgrade.
    pub message: String,
}

impl fmt::Display for SignerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// The concrete-signer seam the audit log / secure logger consumes.
///
/// Phase 7 produces provider *metadata* — the wasmos-security crate
/// never links citadel or fortunecookie directly, so it cannot ship
/// concrete signers. The embedder shim is the seam: after the resolver
/// picks a `crypto.sign` provider row (via [`select_signer_provider`]),
/// the shim instantiates the corresponding TPM / PKCS#11 / software
/// signer and hands it here.
///
/// Non-object-safety concerns don't apply — `Box<dyn Signer>` works
/// exactly the way the audit log needs it to.
pub trait Signer {
    /// The `ProviderId` string the resolver picked. Stamped into every
    /// audit record so operators can trace which signer signed what.
    fn provider_id(&self) -> &str;

    /// Produce a signature over `message`. The audit log passes the
    /// canonical `to_sign` payload — see [`SigningAuditLog`] for the
    /// exact bytes.
    ///
    /// # Errors
    ///
    /// Returns [`SignerError`] on any backend failure. The audit log
    /// records the error and downgrades to unsigned mode from that
    /// record forward; the log itself remains open.
    ///
    /// [`SigningAuditLog`]: crate::SigningAuditLog
    fn sign(&mut self, message: &[u8]) -> Result<Vec<u8>, SignerError>;
}

/// Pick the highest-ranked `crypto.sign` provider row from `registry`,
/// or `None` when no signer was registered.
///
/// Matches the Phase 7 provider-selection pattern exactly: the
/// resolver's default pick is the first row registered under a
/// capability (insertion order == rank), so `providers_for(sign).first()`
/// is the same choice the resolver would make in the absence of policy
/// overrides. The embedder shim consumes the returned metadata to
/// construct a concrete [`Signer`] with the right backend.
///
/// Returns `None` when the registry has no `crypto.sign` row — the
/// caller falls back to unsigned mode with a downgrade notice.
#[must_use]
pub fn select_signer_provider(registry: &ProviderRegistry) -> Option<&Provider> {
    let cap = CapabilityId::new("crypto.sign").ok()?;
    registry.providers_for(&cap).first()
}
