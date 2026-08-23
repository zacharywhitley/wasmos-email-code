//! Discovery entry points — the driver that composes the individual
//! provider constructors into a deterministic boot-time row set, plus
//! the registration convenience.

use alloc::vec::Vec;

use wasmos_capability::Provider;

use crate::providers::{
    audit_log_provider, pkcs11_providers_from, software_providers, tpm_providers_from,
};
use crate::SecurityProbe;

/// Enumerate every security provider that should be considered by the
/// resolver on this boot, in a deterministic order:
///
/// 1. Hardware / vTPM / mock TPM rows (if the probe reports TPM
///    presence).
/// 2. PKCS#11 rows (if the probe reports fetcher availability).
/// 3. Software-fallback rows (always).
/// 4. The audit-log row (always, with its `crypto.sign` requirement).
///
/// This ordering is preserved because `ProviderRegistry::register`
/// keeps insertion order within a capability, and Phase 5's resolver
/// uses insertion order as one of its deterministic tie-break axes
/// (see `wasmos_capability::ProviderRegistry` docs). Emitting the
/// strongest rows first means the resolver's default pick lands on
/// the strongest backend when policy doesn't demand otherwise.
#[must_use]
pub fn discover_security_providers<P: SecurityProbe + ?Sized>(probe: &P) -> Vec<Provider> {
    let mut out = Vec::new();
    // Phase-7.1 / 7.2 / 7.3: route through the enriched constructors
    // so probes that populated `TpmDetails` / `Pkcs11Details` get their
    // extra fields stamped into `configuration`. Probes that override
    // only the bare `tpm()` / `pkcs11()` accessors still work — the
    // default trait projections synthesise a details record.
    out.extend(tpm_providers_from(&probe.tpm_details()));
    out.extend(pkcs11_providers_from(&probe.pkcs11_details()));
    out.extend(software_providers());
    out.push(audit_log_provider());
    out
}

/// Convenience: run [`discover_security_providers`] and register every
/// row into the caller's [`wasmos_capability::ProviderRegistry`].
///
/// Returns the number of rows registered so callers can log the
/// discovery outcome without walking the registry twice.
pub fn register_discovered<P: SecurityProbe + ?Sized>(
    probe: &P,
    registry: &mut wasmos_capability::ProviderRegistry,
) -> usize {
    let rows = discover_security_providers(probe);
    let n = rows.len();
    for row in rows {
        registry.register(row);
    }
    n
}
