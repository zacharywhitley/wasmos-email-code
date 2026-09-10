//! `SecurityProbe`-shaped emission of the three
//! [`wasmos_capability::Provider`] rows this crate contributes to the
//! `wasmos-security` catalogue.
//!
//! Same pattern as [`wasmos_platform_nanos::security`]:
//!
//! * A stable [`ProviderId`] per row — three ids here, one per
//!   capability, because a Cloudflare deployment can enable any subset
//!   of R2/KV/DO independently (bindings live in `wrangler.jsonc`; an
//!   operator can add just one). Operator UX + the audit log want to
//!   distinguish "R2 is present but KV is not" from "the whole
//!   platform-cloudflare block is missing", which a single unified row
//!   cannot express.
//! * [`ProviderProvenance::HostInterface`] — Cloudflare's runtime
//!   satisfies the contract; wasmos does not (and cannot) inspect the
//!   implementation.
//! * A trust set matching the persistence semantics of each backing
//!   store: R2 and KV are `Persistent`; DO is `Ephemeral` at the
//!   fetch-transport surface this crate exposes (the DO's own storage
//!   is persistent, but this row is the fetch handler, not the
//!   storage inside it).
//! * A `configuration` bag carrying the binding name and (for R2/KV)
//!   the target worker URL — the resolver treats it as opaque
//!   key/value; operator UX and the audit log render it verbatim.
//!
//! The [`discover_providers`] entry point takes the caller's config
//! (which bindings to advertise) rather than sniffing the environment,
//! because a Worker's bindings are enumerated in `wrangler.jsonc` at
//! deploy time — there is no runtime probe that says "this binding
//! exists but that one doesn't" without actually hitting the Worker.

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

use crate::caps;

/// Stable provider id for the R2 (object storage) row.
pub const R2_PROVIDER_ID: &str = "platform-cloudflare-r2";

/// Stable provider id for the Workers KV row.
pub const KV_PROVIDER_ID: &str = "platform-cloudflare-kv";

/// Stable provider id for the Durable Objects row.
pub const DO_PROVIDER_ID: &str = "platform-cloudflare-do";

/// Stable version tag stamped on every emitted row so operator UX and
/// the audit log can identify which wire-transport ABI a row was built
/// against. Bumped in lockstep with any incompatible change to the
/// `/platform/*` wire format.
pub const PROVIDER_VERSION: &str = "cf-platform-http-v1";

/// Configuration keys the probe stamps onto every emitted row. Kept
/// distinct from `wasmos-security::config_keys` so a rename shows up
/// on the platform-cloudflare side alone.
pub mod config_keys {
    /// The binding name this row targets (`MY_BUCKET`, `MY_KV`,
    /// `MY_DO`, …). Advertised so the resolver and operator UX can
    /// distinguish two rows on the same platform / capability but
    /// against different bindings.
    pub const BINDING: &str = "binding";
    /// The sibling Worker's URL. Stamped so a deploy that accidentally
    /// misconfigures `WASMOS_CF_WORKER_URL` produces a legible audit
    /// entry (rather than a mystery 502).
    pub const WORKER_URL: &str = "worker-url";
    /// `object-store` / `kv` / `stateful-actor` — the tier tag, kept
    /// symmetric with the analogous key on `wasmos-platform-nanos`
    /// rows so operator UX can render both catalogue slices uniformly.
    pub const TIER: &str = "tier";
    /// `r2` / `kv` / `do` — the wire segment. Same convention the
    /// Worker uses for its route prefix; stamped so the operator can
    /// grep an audit entry against a route.
    pub const WIRE_SEGMENT: &str = "wire-segment";
}

/// What the caller wants each capability of this crate to advertise.
///
/// A single `PlatformConfig` produces up to three rows via
/// [`discover_providers`]. Every binding is optional — an operator
/// running an R2-only deployment passes `Some(...)` for [`Self::r2`]
/// and `None` for the others; the resolver only sees the row(s) that
/// were configured, which matches "the resolver never sees fake
/// success" discipline the sibling `wasmos-platform-nanos` observes.
#[derive(Debug, Clone, Default)]
pub struct PlatformConfig {
    /// The base URL of the sibling Cloudflare Worker exposing
    /// `/platform/*`. Passed through into every emitted row's
    /// [`config_keys::WORKER_URL`] entry so the audit log can render
    /// which endpoint the row will hit.
    pub worker_url: String,
    /// R2 bucket binding name, if the deployment includes R2. See
    /// [`config_keys::BINDING`] for the value's shape.
    pub r2: Option<String>,
    /// Workers KV namespace binding name, if the deployment includes
    /// KV.
    pub kv: Option<String>,
    /// Durable Object binding name, if the deployment includes DOs.
    pub durable_object: Option<String>,
}

impl PlatformConfig {
    /// Construct a config with just the worker URL — no bindings
    /// enabled. Convenience for the default "resolve worker URL from
    /// env, add bindings chainably" pattern.
    #[must_use]
    pub fn new(worker_url: impl Into<String>) -> Self {
        Self {
            worker_url: worker_url.into(),
            r2: None,
            kv: None,
            durable_object: None,
        }
    }

    /// Chainable R2 binding.
    #[must_use]
    pub fn with_r2(mut self, binding: impl Into<String>) -> Self {
        self.r2 = Some(binding.into());
        self
    }

    /// Chainable KV binding.
    #[must_use]
    pub fn with_kv(mut self, binding: impl Into<String>) -> Self {
        self.kv = Some(binding.into());
        self
    }

    /// Chainable Durable Object binding.
    #[must_use]
    pub fn with_durable_object(mut self, binding: impl Into<String>) -> Self {
        self.durable_object = Some(binding.into());
        self
    }
}

/// Emit the Provider rows the current [`PlatformConfig`] enables.
///
/// Order — R2, then KV, then DO — is deterministic so downstream tests
/// and audit rendering can rely on it.
///
/// # Panics
///
/// Only if the compile-time [`caps`] / [`R2_PROVIDER_ID`] /
/// [`KV_PROVIDER_ID`] / [`DO_PROVIDER_ID`] constants fail
/// [`CapabilityId::new`] / [`ProviderId::new`] — those are guarded by
/// the `every_capability_id_is_grammar_valid` /
/// `every_provider_id_is_grammar_valid` tests in this file.
#[must_use]
pub fn discover_providers(cfg: &PlatformConfig) -> Vec<Provider> {
    let mut out = Vec::new();
    if let Some(binding) = &cfg.r2 {
        out.push(build_r2_provider(&cfg.worker_url, binding));
    }
    if let Some(binding) = &cfg.kv {
        out.push(build_kv_provider(&cfg.worker_url, binding));
    }
    if let Some(binding) = &cfg.durable_object {
        out.push(build_do_provider(&cfg.worker_url, binding));
    }
    out
}

fn cap(id: &str) -> CapabilityId {
    CapabilityId::new(id)
        .expect("wasmos-platform-cloudflare: capability id must satisfy CapabilityId::new grammar")
}

fn pid(id: &str) -> ProviderId {
    ProviderId::new(id)
        .expect("wasmos-platform-cloudflare: provider id must satisfy ProviderId::new grammar")
}

/// Build the R2 [`Provider`] row for the given binding. Kept public so
/// downstream tests can synthesise a row directly rather than going
/// through [`discover_providers`].
///
/// Shape:
///
/// * `id` = [`R2_PROVIDER_ID`]
/// * `capability` = [`caps::OBJECT_STORE`]
/// * `provenance` = [`ProviderProvenance::HostInterface`]
/// * `trust` = `Persistent` (R2 storage survives restarts)
/// * `configuration` = `binding=<name>`, `worker-url=<url>`,
///   `tier=object-store`, `wire-segment=r2`.
#[must_use]
pub fn build_r2_provider(worker_url: &str, binding: &str) -> Provider {
    Provider::new(
        pid(R2_PROVIDER_ID),
        cap(caps::OBJECT_STORE),
        ProviderProvenance::HostInterface,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Persistent))
    .with_version(PROVIDER_VERSION)
    .with_configuration(config_keys::TIER, "object-store")
    .with_configuration(config_keys::WIRE_SEGMENT, "r2")
    .with_configuration(config_keys::BINDING, binding)
    .with_configuration(config_keys::WORKER_URL, worker_url)
}

/// Build the Workers KV [`Provider`] row. See [`build_r2_provider`]
/// for the shape convention.
#[must_use]
pub fn build_kv_provider(worker_url: &str, binding: &str) -> Provider {
    Provider::new(
        pid(KV_PROVIDER_ID),
        cap(caps::KV),
        ProviderProvenance::HostInterface,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Persistent))
    .with_version(PROVIDER_VERSION)
    .with_configuration(config_keys::TIER, "kv")
    .with_configuration(config_keys::WIRE_SEGMENT, "kv")
    .with_configuration(config_keys::BINDING, binding)
    .with_configuration(config_keys::WORKER_URL, worker_url)
}

/// Build the Durable Objects [`Provider`] row. Trust set is
/// `Ephemeral` because the capability this row satisfies is the DO's
/// fetch-transport surface, not the DO's internal storage. See
/// [`crate::caps::STATEFUL_ACTOR`] for the capability contract.
#[must_use]
pub fn build_do_provider(worker_url: &str, binding: &str) -> Provider {
    Provider::new(
        pid(DO_PROVIDER_ID),
        cap(caps::STATEFUL_ACTOR),
        ProviderProvenance::HostInterface,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Ephemeral))
    .with_version(PROVIDER_VERSION)
    .with_configuration(config_keys::TIER, "stateful-actor")
    .with_configuration(config_keys::WIRE_SEGMENT, "do")
    .with_configuration(config_keys::BINDING, binding)
    .with_configuration(config_keys::WORKER_URL, worker_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_capability::ProviderRegistry;

    #[test]
    fn empty_config_produces_no_rows() {
        let cfg = PlatformConfig::new("http://localhost:8787");
        assert!(discover_providers(&cfg).is_empty());
    }

    #[test]
    fn config_with_only_r2_produces_only_r2_row() {
        let cfg = PlatformConfig::new("http://localhost:8787").with_r2("MY_BUCKET");
        let rows = discover_providers(&cfg);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_str(), R2_PROVIDER_ID);
        assert_eq!(rows[0].capability.as_str(), caps::OBJECT_STORE);
    }

    #[test]
    fn config_with_all_three_produces_three_rows_in_stable_order() {
        let cfg = PlatformConfig::new("http://localhost:8787")
            .with_r2("MY_BUCKET")
            .with_kv("MY_KV")
            .with_durable_object("MY_DO");
        let rows = discover_providers(&cfg);
        assert_eq!(rows.len(), 3);
        // Deterministic ordering — R2, KV, DO.
        assert_eq!(rows[0].id.as_str(), R2_PROVIDER_ID);
        assert_eq!(rows[1].id.as_str(), KV_PROVIDER_ID);
        assert_eq!(rows[2].id.as_str(), DO_PROVIDER_ID);
    }

    #[test]
    fn r2_row_shape_pins_persistence_and_config_keys() {
        let row = build_r2_provider("http://worker", "MY_BUCKET");
        assert_eq!(row.provenance, ProviderProvenance::HostInterface);
        assert!(row.trust.contains(TrustProperty::Persistent));
        assert!(!row.trust.contains(TrustProperty::Ephemeral));
        assert_eq!(row.version.as_deref(), Some(PROVIDER_VERSION));
        assert_eq!(
            row.configuration
                .get(config_keys::BINDING)
                .map(String::as_str),
            Some("MY_BUCKET"),
        );
        assert_eq!(
            row.configuration
                .get(config_keys::WORKER_URL)
                .map(String::as_str),
            Some("http://worker"),
        );
        assert_eq!(
            row.configuration.get(config_keys::TIER).map(String::as_str),
            Some("object-store"),
        );
        assert_eq!(
            row.configuration
                .get(config_keys::WIRE_SEGMENT)
                .map(String::as_str),
            Some("r2"),
        );
    }

    #[test]
    fn kv_row_shape_matches_persistence_expectations() {
        let row = build_kv_provider("http://worker", "MY_KV");
        assert!(row.trust.contains(TrustProperty::Persistent));
        assert_eq!(
            row.configuration
                .get(config_keys::WIRE_SEGMENT)
                .map(String::as_str),
            Some("kv"),
        );
    }

    #[test]
    fn do_row_is_ephemeral_not_persistent() {
        // The DO's own storage is persistent, but this row is the
        // fetch-transport surface — that's `Ephemeral` in the trust
        // vocabulary of `wasmos-capability`.
        let row = build_do_provider("http://worker", "MY_DO");
        assert!(row.trust.contains(TrustProperty::Ephemeral));
        assert!(!row.trust.contains(TrustProperty::Persistent));
        assert_eq!(
            row.configuration
                .get(config_keys::WIRE_SEGMENT)
                .map(String::as_str),
            Some("do"),
        );
    }

    #[test]
    fn every_provider_id_is_grammar_valid() {
        for id in [R2_PROVIDER_ID, KV_PROVIDER_ID, DO_PROVIDER_ID] {
            ProviderId::new(id)
                .unwrap_or_else(|e| panic!("provider id {id:?} failed grammar check: {e:?}"));
        }
    }

    #[test]
    fn discovered_rows_can_be_registered_without_panic() {
        let cfg = PlatformConfig::new("http://localhost:8787")
            .with_r2("MY_BUCKET")
            .with_kv("MY_KV")
            .with_durable_object("MY_DO");
        let mut reg = ProviderRegistry::new();
        for row in discover_providers(&cfg) {
            reg.register(row);
        }
        // Three capabilities, each with exactly one row.
        let by_cap = reg.capabilities();
        assert_eq!(by_cap.len(), 3);
    }
}
