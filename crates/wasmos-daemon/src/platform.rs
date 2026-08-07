//! F5 — env-driven platform-crate discovery.
//!
//! One daemon binary must run on any container target — Cloudflare
//! Containers, Fly Machines, or a generic host — and auto-detect the
//! platform at boot rather than at compile time. That rules out the
//! Cargo-feature gating pattern the sibling `wasmos-node` uses for
//! `wasmos-platform-nanos` (see `wasmos-node/src/tpm.rs`). Instead this
//! module hosts the two zero-arg entry points the platform crates now
//! expose:
//!
//! * [`wasmos_platform_cloudflare::discover_providers_from_env`] — emits
//!   `platform-cloudflare-*` rows when the operator has stamped R2 / KV
//!   / DO binding names into the `WASMOS_CF_*_BINDING` env vars.
//! * [`wasmos_platform_fly::discover_providers_from_env`] — emits
//!   `platform-fly-*` rows when either the Fly Machines API token+app
//!   pair OR a Fly volume manifest / `/proc/mounts` shape is present.
//!
//! Neither call fails loudly on a "not on this platform" env — both
//! return an empty vec when the operator's env does not enable them,
//! matching the "no fake success" discipline the sibling
//! `wasmos-platform-nanos` observes.
//!
//! ## Registration into the runtime `ProviderRegistry` (Task #21)
//!
//! The `System` seam gap this module previously documented is now
//! closed: [`wasmos_runtime::bootstrap::System`] carries a shared
//! [`wasmos_capability::ProviderRegistry`] behind
//! `Arc<Mutex<...>>`, exposed as
//! [`wasmos_runtime::bootstrap::System::provider_registry`] and
//! mutated via
//! [`wasmos_runtime::bootstrap::System::register_providers`]. On
//! every daemon boot [`crate::server::serve`] calls
//! `system.register_providers(discover_platform_providers())` so the
//! emitted rows land in the runtime-owned registry AND get logged
//! via [`log_discovery_summary`]. Downstream consumers query the
//! catalogue via the SQL projection the runtime publishes:
//!
//! ```sql
//! SELECT * FROM "wasmos.providers.discovered";
//! ```
//!
//! The observable boot behaviour is now:
//!
//! 1. Both env-driven `discover_providers_from_env()` entry points
//!    fire on every daemon boot (they're cheap — a handful of
//!    `getenv` calls + `String::new` allocations).
//! 2. The composed row set is pushed into the runtime's shared
//!    `ProviderRegistry` via `System::register_providers`; the
//!    returned count is stamped alongside the summary log line so
//!    an operator watching `journalctl` sees the row-injection
//!    happened.
//! 3. The composed row set is ALSO stamped into the boot log via
//!    [`tracing::info!`] with `provider_count` + the concrete
//!    provider ids in the message.
//! 4. Rows remain queryable via the SQL projection for the process
//!    lifetime; a follow-on `CALL wasmos.system.refresh()` is
//!    required to re-materialize the projection AFTER a subsequent
//!    `register_providers` call (bootstrap already refreshes once
//!    after installing the projection at boot).

use wasmos_capability::Provider;

/// Compose the platform-crate discovery run.
///
/// Deterministic order — Cloudflare rows first, Fly rows second — so
/// downstream log aggregation and any eventual test-side assertion on
/// the composed vec can rely on it. Both underlying calls are
/// idempotent (see the corresponding crate-level docs) so calling
/// `discover_platform_providers` on every boot never accumulates
/// duplicates across a dev-iteration cycle.
#[must_use]
pub fn discover_platform_providers() -> Vec<Provider> {
    let mut out = Vec::new();
    out.extend(wasmos_platform_cloudflare::discover_providers_from_env());
    out.extend(wasmos_platform_fly::discover_providers_from_env());
    out
}

/// Emit a boot-log summary of the discovered rows. Split from
/// [`discover_platform_providers`] so tests can drive the discovery
/// call without asserting on tracing output. Called once from
/// [`crate::server::serve`] after `bootstrap::init` succeeds.
///
/// The log line shape is stable — the F5 verify script and any
/// operator-side `grep "platform.*discovery"` invocation depends on
/// it:
///
/// ```text
/// wasmos-daemon platform-crate discovery: <N> providers registered — <id1>,<id2>,...
/// ```
///
/// When N is zero the message reads `0 providers registered (no
/// platform env vars set)` so an operator running the daemon locally
/// without CF or Fly env sees an unambiguous "yes the probe ran, no
/// it found nothing" signal.
pub fn log_discovery_summary(rows: &[Provider]) {
    if rows.is_empty() {
        tracing::info!(
            provider_count = 0_usize,
            "wasmos-daemon platform-crate discovery: 0 providers registered \
             (no platform env vars set)"
        );
        return;
    }
    let ids: Vec<&str> = rows.iter().map(|p| p.id.as_str()).collect();
    tracing::info!(
        provider_count = rows.len(),
        provider_ids = %ids.join(","),
        "wasmos-daemon platform-crate discovery: {} providers registered — {}",
        rows.len(),
        ids.join(","),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Discovery must return a `Vec` — the exact contents depend on
    /// env state, which cargo's parallel test harness cannot reliably
    /// control here. What we CAN pin without racing sibling tests is
    /// that the call itself does not panic and produces a well-typed
    /// vec.
    #[test]
    fn discovery_returns_a_vec_without_panicking() {
        let _rows = discover_platform_providers();
    }

    /// The summary logger must accept both an empty and a populated
    /// row set without panicking. Content assertions live in
    /// `tests/platform_discovery.rs` where an ENV_LOCK can serialize
    /// env mutation.
    #[test]
    fn log_summary_handles_empty_and_populated() {
        log_discovery_summary(&[]);
        // Non-empty path exercised end-to-end from the integration
        // test which sets the CF binding env vars under ENV_LOCK.
    }
}
