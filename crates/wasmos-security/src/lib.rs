//! `wasmos-security` — Phase 7 of the wasmos-init bootstrap
//! (ADR-0006 §17-§18).
//!
//! ## What this crate is
//!
//! A **provider catalogue**, not a crypto stack. The whole point of §17
//! is that TPM, PKCS#11, and software-fallback signers are expressed as
//! ordinary `wasmos_capability::Provider` values so the resolver
//! (Phase 5) can pick between them by the same rank/policy rules it
//! applies to any other capability. There is no `SecurityBackend`
//! trait, no crypto abstraction, no "security subsystem" — just Phase 4
//! rows.
//!
//! ## Vocabulary (design §17)
//!
//! The [`caps`] module exports the `crypto.*` capability id vocabulary
//! plus [`caps::AUDIT_LOG`]. `crypto.random`, `crypto.sign`,
//! `crypto.verify`, `crypto.key-storage`, `crypto.seal`,
//! `crypto.unseal`, and `crypto.attestation` are the seven listed in
//! §17. `audit-log` follows because Phase 7 wires it to whichever
//! `crypto.sign` provider the resolver ends up picking (see
//! [`audit_log_provider`]).
//!
//! ## Discovery
//!
//! [`discover_security_providers`] takes a [`SecurityProbe`] — a tiny
//! trait the caller implements by driving citadel's TPM auto-detect
//! (`/dev/tpmrm0`, vTPM component, mock) and fortunecookie's PKCS#11
//! side-loaded fetcher pattern (FC-0022 § Signing contract). Both are
//! inspection primitives the surrounding host already has; this crate
//! deliberately does not link the citadel or fortunecookie crates
//! itself because their dep graphs pin different wasmtime lines
//! (FC-0022) and pulling either into `no_std` bootstrap would be a
//! layering violation.
//!
//! The returned `Vec<Provider>` is ready to register into a
//! `ProviderRegistry` — the caller merges it into whatever registry
//! the boot sequence is building.
//!
//! ## Trust properties (design §18)
//!
//! Each provider carries a [`ProviderTrust`] set that pins §18's
//! trust vocabulary onto the concrete backend:
//!
//! | Provider                 | Provenance         | Trust                                                                |
//! |--------------------------|--------------------|----------------------------------------------------------------------|
//! | `citadel-tpm2`           | `HardwareBacked`   | `HardwareBacked + NonExtractableKey + Attestable + Persistent`       |
//! | `citadel-tpm2-nanos-crb` | `HardwareBacked`   | `HardwareBacked + NonExtractableKey + Attestable + Persistent`       |
//! | `citadel-vtpm`           | `SoftwareFallback` | `SoftwareBacked + NonExtractableKey + Attestable + Persistent`       |
//! | `citadel-mock-tpm`       | `SoftwareFallback` | `SoftwareBacked + ExtractableKey + Ephemeral`                        |
//! | `fc-pkcs11`              | `HostInterface`    | `HardwareBacked + NonExtractableKey + Persistent`                    |
//! | `fc-signer-sw`           | `SoftwareFallback` | `SoftwareBacked + ExtractableKey + Ephemeral`                        |
//! | `wasmos-audit-log`       | `WasmosService`    | `Persistent` (audit chain persists; trust inherits from its signer)  |
//!
//! The `citadel-tpm2` and `fc-pkcs11` rows are emitted by this crate
//! itself — `citadel-tpm2` from a `SecurityProbe` inspecting
//! `/dev/tpmrm0`, `fc-pkcs11` from a probe reporting fortunecookie's
//! FC-0022 fetcher pair. The `citadel-tpm2-nanos-crb` row is emitted
//! by the sibling `wasmos-platform-nanos` crate (ADR-0019 Phase N3),
//! which wraps the Nanos-kernel TPM 2.0 CRB syscall into the same
//! `Provider` shape so the resolver picks it interchangeably with the
//! other `citadel-*` rows on a Nanos node. On a swtpm-backed dev node
//! that crate demotes the emitted row's provenance to
//! `SoftwareFallback` (trust set unchanged) so the resolver's rank
//! pass keeps a real hardware TPM above the dev backing when both
//! are visible.
//!
//! Software fallback is always present. TPM and PKCS#11 rows appear
//! only when the probe reports presence — no fake success.
//!
//! ## No special-cases invariant
//!
//! Design §17 is explicit: security is "expressed as capability
//! providers rather than special cases." This crate observes that by
//! producing *only* `Provider` values. There is no cross-cutting
//! `SecuritySubsystem` type the rest of the tree has to know about.
//! Downstream code — resolver, controller, audit log — reads the
//! `crypto.*` rows out of the shared registry.

#![no_std]
#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use wasmos_capability::CapabilityId;

// ---------------------------------------------------------------------
// Capability vocabulary (design §17)
// ---------------------------------------------------------------------

pub mod caps;

/// Build a [`CapabilityId`] for one of the [`caps`] constants.
///
/// The [`caps`] constants are checked against `CapabilityId::new`'s
/// grammar (non-empty, no whitespace) so this helper never fails at
/// runtime — but the checked constructor is what Phase 4 exposes, so
/// we bubble its `Result` up rather than paper over it with `expect`.
///
/// # Errors
///
/// Returns [`wasmos_capability::CapabilityIdError`] verbatim from
/// [`CapabilityId::new`]; in practice the constants in [`caps`]
/// satisfy the grammar and no error is possible.
pub fn cap(id: &str) -> Result<CapabilityId, wasmos_capability::CapabilityIdError> {
    CapabilityId::new(id)
}

// ---------------------------------------------------------------------
// SecurityProbe — the discovery injection point
// ---------------------------------------------------------------------

mod tpm;
pub use tpm::{TpmDetails, TpmPresence};

mod pkcs11;
pub use pkcs11::{
    Pkcs11Details, Pkcs11Key, Pkcs11Object, Pkcs11ObjectClass, Pkcs11Presence, Pkcs11Walker,
    StaticPkcs11Walker,
};


pub mod config_keys;
pub mod pkcs11_meta;

mod probe;
pub use probe::{SecurityProbe, StaticProbe};

mod providers;
pub use providers::{
    audit_log_provider, pkcs11_providers, pkcs11_providers_from, software_providers,
    tpm_providers, tpm_providers_from,
};

mod discovery;
pub use discovery::{discover_security_providers, register_discovered};

mod diagnostics;
pub use diagnostics::{render_discovery, render_pkcs11_objects};

#[cfg(test)]
mod tests;
