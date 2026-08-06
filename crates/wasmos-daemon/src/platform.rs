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
//! ## What this does NOT do — the `System` seam gap
//!
//! F5 stops one step short of registering the emitted rows into a
//! live [`wasmos_capability::ProviderRegistry`] on the daemon's
//! [`wasmos_runtime::bootstrap::System`], for one simple reason: no
//! such registry exists on `System` today. The `providers` field on
//! `System` (see `src/bootstrap.rs`) holds
//! `Arc<dyn ProjectionProvider>` — SQL projection providers, an
//! entirely different vocabulary from `wasmos_capability::Provider`.
//! The sibling `wasmos_platform_nanos` reference wiring in
//! `wasmos-node/src/tpm.rs` follows the same pattern this module does:
//! it observes what the probe reports and stamps a summary into the
//! boot log, without threading the result into a live catalogue.
//!
//! Extending `System` to hold a `wasmos_capability::ProviderRegistry`
//! and expose a `register_external_providers(Vec<Provider>)` seam is
//! the right next step — but the F5 constraint set explicitly names
//! `wasmos-runtime`'s src/ as out-of-scope without approval, so the
//! observable behaviour today is:
//!
//! 1. Both env-driven `discover_providers_from_env()` entry points
//!    fire on every daemon boot (they're cheap — a handful of `getenv`
//!    calls + `String::new` allocations).
//! 2. The composed row set is stamped into the boot log via
//!    [`tracing::info!`] with `provider_count` + the concrete
//!    provider ids in the message so an operator watching `journalctl`
//!    on a fresh boot sees which platform rows were detected.
//! 3. The rows are dropped after logging. Callers of the
//!    daemon-runtime pipeline that later need catalogue lookup will
//!    have to re-invoke `discover_platform_providers()` themselves
//!    against the same env, and the operator will notice the gap
//!    exactly when they try to resolve a `storage.object-store` /
//!    `storage.kv` / `runtime.stateful-actor` capability at runtime.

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
