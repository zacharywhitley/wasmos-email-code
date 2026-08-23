//! Typed accessors for the PKCS#11 configuration keys the discovery
//! driver stamps onto emitted [`Provider`] rows (Phase-7.2.next).
//!
//! Callers that resolved a `crypto.sign` provider and want to know
//! which shared library / slot / URI / algorithm / kid it names can
//! call these free functions instead of reaching into
//! [`Provider::configuration`] with the raw string keys from
//! [`crate::config_keys`]. The functions are total: any provider is a
//! legal argument; non-PKCS#11 rows return `None` for every field,
//! matching the presence-enum-absent path exactly.
//!
//! * [`module_url`] / [`slot_index`] read the module-wide keys the
//!   Phase-7.2 concrete flow stamps on every PKCS#11 row (aggregate
//!   and per-key).
//! * [`uri`] / [`algorithm`] / [`kid`] read the per-key keys the
//!   Phase-7.3 per-key row path stamps.
//!
//! [`slot_index`] returns `None` when the value fails to parse as a
//! `u32` — the presence-enum contract is that the config bag is opaque
//! pass-through, so a malformed value is reported as absent rather
//! than as a panic.
//!
//! [`Provider`]: wasmos_capability::Provider
//! [`Provider::configuration`]: wasmos_capability::Provider::configuration

use crate::config_keys;
use wasmos_capability::Provider;

/// Path / URL to the PKCS#11 shared library the token is loaded
/// through, or `None` when the row is not a PKCS#11 row or the
/// stamp was not populated.
#[must_use]
pub fn module_url(provider: &Provider) -> Option<&str> {
    provider
        .configuration
        .get(config_keys::PKCS11_MODULE_URL)
        .map(alloc::string::String::as_str)
}

/// Decimal slot id (parsed as `u32`). `None` when the row is not
/// PKCS#11, when the stamp was not populated, or when the stamp
/// exists but fails `u32::from_str` — malformed configuration is
/// reported as absence rather than panicking.
#[must_use]
pub fn slot_index(provider: &Provider) -> Option<u32> {
    provider
        .configuration
        .get(config_keys::PKCS11_SLOT_INDEX)
        .and_then(|s| s.parse::<u32>().ok())
}

/// RFC 7512 URI naming one token-resident key. Set on per-key
/// rows only; `None` on aggregate rows.
#[must_use]
pub fn uri(provider: &Provider) -> Option<&str> {
    provider
        .configuration
        .get(config_keys::PKCS11_URI)
        .map(alloc::string::String::as_str)
}

/// Symbolic COSE algorithm tag (`"EdDSA"`, `"ES256"`, …). Set on
/// per-key rows when the probe knew it; `None` otherwise.
#[must_use]
pub fn algorithm(provider: &Provider) -> Option<&str> {
    provider
        .configuration
        .get(config_keys::PKCS11_ALGORITHM)
        .map(alloc::string::String::as_str)
}

/// Symbolic COSE `kid` header. Set on per-key rows when the probe
/// knew it; `None` otherwise.
#[must_use]
pub fn kid(provider: &Provider) -> Option<&str> {
    provider
        .configuration
        .get(config_keys::PKCS11_KID)
        .map(alloc::string::String::as_str)
}

/// Count of `CKO_PUBLIC_KEY` objects the walker enumerated
/// (Phase-7.3.next). `None` on non-PKCS#11 rows and on rows built
/// from a details record whose `objects` list was empty (no walker
/// ran). Malformed decimal reports as absence, matching
/// [`slot_index`].
#[must_use]
pub fn object_count_public_key(provider: &Provider) -> Option<u32> {
    provider
        .configuration
        .get(config_keys::PKCS11_OBJECT_COUNT_PUBLIC_KEY)
        .and_then(|s| s.parse::<u32>().ok())
}

/// Count of `CKO_CERTIFICATE` objects the walker enumerated. Same
/// contract as [`object_count_public_key`].
#[must_use]
pub fn object_count_certificate(provider: &Provider) -> Option<u32> {
    provider
        .configuration
        .get(config_keys::PKCS11_OBJECT_COUNT_CERTIFICATE)
        .and_then(|s| s.parse::<u32>().ok())
}
