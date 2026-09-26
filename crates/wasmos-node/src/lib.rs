//! `wasmos-node` (library) — the pieces the `wasmos-node`
//! bin composes, factored out so both the bin and its tests exercise
//! the same code paths.
//!
//! Phase N1 of ADR-0019. See `crates/wasmos-node/README.md` for
//! operator-facing docs and `docs/adr/ADR-0019-wasmos-on-nanos.md` for the
//! architectural context.
//!
//! ## What lives here
//!
//! - [`config`]: env-var parsing into a [`config::NodeConfig`], the
//!   Nanos-flavoured counterpart to `wasmos-delivery-boot`'s CLI
//!   argv parser.
//! - [`platform`]: Nanos-specific defaults (default paths, JSON
//!   summary formatting for the console) and the placeholder Phase 11
//!   [`RuntimeProvider`] the node selects at boot.
//! - [`run`]: the top-level `boot_node` entry point that drives the
//!   delivery-layer pipeline, calling `wasmos_delivery_boot::run_boot`
//!   under the hood.
//! - [`tpm`]: Phase N3 glue over `wasmos-platform-nanos` — probes the
//!   Nanos-CRB TPM and folds the result into the JSON boot summary.
//!   Gated behind the `nanos-tpm` feature; the JSON summary omits the
//!   `tpm` field when the feature is off.
//! - [`providers`]: Task #21 sibling — registers the platform-crate
//!   discovery output ([`tpm::probe_tpm_rows_and_summary`]'s rows)
//!   into a local `Arc<Mutex<wasmos_capability::ProviderRegistry>>`
//!   and renders it as the boot summary's `providers` field
//!   (SQL-projection parity with the daemon's
//!   `wasmos.providers.discovered`). Gated behind `nanos-tpm` since
//!   the TPM probe is the only current row source; when off, the
//!   `providers` field is omitted from the boot JSON.
//!
//! The bin (`src/main.rs`) is a thin wrapper: read env, call
//! `run::boot_node`, print JSON, translate errors into exit codes
//! matching wasmos-delivery-boot (0 ok, 1 expected error, 2
//! unexpected).
//!
//! [`RuntimeProvider`]: wasmos_runtime_provider::RuntimeProvider

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

pub mod config;
pub mod platform;
#[cfg(feature = "_tpm-any")]
pub mod providers;
pub mod run;
pub mod tpm;
pub mod tpm_backend;

/// Test-only helpers. Kept crate-visible so per-module tests can
/// serialize env-var mutations without depending on external
/// crates like `serial_test`. Every test that mutates a
/// `WASMOS_*` env var acquires `ENV_LOCK` for the duration of the
/// mutation + assertion.
#[cfg(test)]
pub(crate) mod test_env {
    use std::sync::Mutex;
    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());
}
