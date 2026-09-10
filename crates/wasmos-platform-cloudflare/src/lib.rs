//! `wasmos-platform-cloudflare` — platform crate exposing the three
//! Cloudflare-native runtime facilities we care about — R2 object
//! storage, Workers KV, and Durable Objects — as ordinary
//! [`wasmos_capability::Provider`] rows in the
//! [`wasmos_security`]-shaped catalogue.
//!
//! Sibling to [`wasmos_platform_nanos`](../wasmos_platform_nanos) — the
//! Nanos-side TPM syscall wrapper — with the same "surface a
//! platform-native facility as a Provider row" shape, and the same
//! narrow dep graph (no wasmtime, no serde-of-provider-rows, no heavy
//! transport crates beyond the one HTTP client every operation goes
//! through).
//!
//! ## Layering
//!
//! The wasmos-daemon runs INSIDE a Cloudflare Container as a native
//! Rust process. It does NOT have first-class JavaScript
//! `env.<binding>.get(...)` access to R2/KV/DO — those APIs live in the
//! Worker isolate that wraps the container, not in the container
//! itself. So this crate cannot call the CF bindings directly.
//!
//! Instead:
//!
//! ```text
//! wasm guest
//!     |
//!     v  (imports storage.object-store / storage.kv / runtime.stateful-actor
//!         from wasmos-security's registered rows)
//! wasmos-security Provider row (one of the three ids in this crate)
//!     |
//!     v
//! wasmos-platform-cloudflare::{R2,Kv,DurableObject} client
//!     |
//!     v  (HTTP over the container's tokio-bound reqwest client)
//! http://<WASMOS_CF_WORKER_URL>/platform/{r2|kv|do}/<binding>/<key>
//!     |
//!     v
//! deploy/container/cloudflare/src/index.ts (extended by the same task)
//!     |
//!     v  (CF binding call: env[binding].get(...) / .put(...) / .delete(...))
//! CF R2 / KV / Durable Object runtime
//! ```
//!
//! This is "the platform crate is a native-shaped wrapper over HTTP" —
//! same net shape as if Cloudflare exposed a Unix socket from the
//! container into the Worker, just with HTTP as the transport that
//! Cloudflare Containers actually make available today.
//!
//! ## Worker URL discovery
//!
//! Every constructor takes an explicit `worker_url: String` argument so
//! embedders can pin a specific URL (unit tests inject their local
//! `127.0.0.1:<port>` here). [`worker_url_from_env`] resolves the
//! shared discovery convention — the daemon reads
//! `WASMOS_CF_WORKER_URL` (default `http://localhost:8787`, matching
//! the `wrangler dev` default port) and hands it into each constructor.
//!
//! ## Provider rows
//!
//! [`security::discover_providers`] emits three rows — one per
//! capability the crate covers. Each row carries a distinct
//! [`ProviderId`](wasmos_capability::ProviderId) so the resolver
//! (Phase 5) can pick between them independently:
//!
//! * `platform-cloudflare-r2` — `storage.object-store`
//! * `platform-cloudflare-kv` — `storage.kv`
//! * `platform-cloudflare-do` — `runtime.stateful-actor`
//!
//! Rationale for three ids rather than one unified `platform-cloudflare`
//! id: operator UX + the audit log want to distinguish "R2 is present
//! but KV is not" (a common misconfiguration — an operator forgets to
//! add the KV binding to `wrangler.jsonc`), which a single row cannot
//! express. The Cost is trivial — three `Provider::new` calls.
//!
//! ## Trust
//!
//! All three rows are `HostInterface` provenance — Cloudflare's runtime
//! satisfies the capability contract, and wasmos doesn't (and cannot)
//! introspect the underlying implementation. Trust is `Persistent` for
//! R2/KV (both live on CF's storage plane; state survives across
//! container / Worker restarts) and `Ephemeral` for DO (a Durable
//! Object's storage is itself persistent, but the fetch-shaped surface
//! this crate exposes is a request/response transport, not a trust
//! root).
//!
//! ## Testability
//!
//! Every wire operation lives behind an async fn that takes the
//! `worker_url` explicitly, so tests inject a local hyper server bound
//! to `127.0.0.1:0` and assert on the exact bytes the client sends
//! (method + path + body) and the shape of the response the client
//! parses. See [`tests`](tests) inside each of the three
//! per-capability modules for the request/response cycles the tests
//! pin.
//!
//! ## Cross-references
//!
//! - Companion Worker code:
//!   `deploy/container/cloudflare/src/index.ts` — the `/platform/*`
//!   route handlers this crate calls into.
//! - Sibling platform crate: [`wasmos_platform_nanos`] — same "platform
//!   facility as a Provider row" shape, wrapping Nanos TPM syscalls.
//! - Catalogue this crate extends: [`wasmos_security`].

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

pub mod caps;
pub mod durable_object;
pub mod kv;
pub mod r2;
pub mod security;
pub mod transport;

#[cfg(test)]
mod testutil;

use std::env;

pub use durable_object::CloudflareDurableObject;
pub use kv::CloudflareKv;
pub use r2::CloudflareR2;
pub use security::{
    discover_providers, PlatformConfig, DO_PROVIDER_ID, KV_PROVIDER_ID, PROVIDER_VERSION,
    R2_PROVIDER_ID,
};
pub use transport::{PlatformError, PlatformResult};

use wasmos_capability::Provider;

/// Environment variable the daemon reads to locate the sibling
/// Cloudflare Worker. Set inside the container by `entrypoint.sh` when
/// the daemon boots; falls back to [`DEFAULT_WORKER_URL`] for
/// `wrangler dev` local flows.
pub const WORKER_URL_ENV: &str = "WASMOS_CF_WORKER_URL";

/// Default Worker URL — the port `wrangler dev` binds to by default.
/// Production deployments MUST set [`WORKER_URL_ENV`] explicitly (the
/// container's entrypoint should stamp the deployed
/// `https://<worker>.<account>.workers.dev` into it).
pub const DEFAULT_WORKER_URL: &str = "http://localhost:8787";

/// Env var: R2 bucket binding name. When set, the daemon's boot-time
/// discovery emits a `platform-cloudflare-r2` provider row against
/// this binding. Unset → no R2 row. Mirrors the `[[r2_buckets]]`
/// binding operators declare in `wrangler.jsonc`.
pub const R2_BINDING_ENV: &str = "WASMOS_CF_R2_BINDING";

/// Env var: Workers KV namespace binding name. Same shape as
/// [`R2_BINDING_ENV`] — presence gates a `platform-cloudflare-kv`
/// provider row. Mirrors the `[[kv_namespaces]]` binding operators
/// declare in `wrangler.jsonc`.
pub const KV_BINDING_ENV: &str = "WASMOS_CF_KV_BINDING";

/// Env var: Durable Object binding name. Presence gates a
/// `platform-cloudflare-do` provider row. Mirrors the `[[durable_objects.bindings]]`
/// entry operators declare in `wrangler.jsonc`.
pub const DO_BINDING_ENV: &str = "WASMOS_CF_DO_BINDING";

/// Resolve the Worker URL from the environment.
///
/// Reads [`WORKER_URL_ENV`] and falls back to [`DEFAULT_WORKER_URL`]
/// when the variable is unset or empty. Trailing slashes are trimmed so
/// downstream `format!("{worker_url}/platform/...")` never doubles up.
#[must_use]
pub fn worker_url_from_env() -> String {
    match env::var(WORKER_URL_ENV) {
        Ok(v) if !v.trim().is_empty() => v.trim().trim_end_matches('/').to_string(),
        _ => DEFAULT_WORKER_URL.to_string(),
    }
}

/// Env-driven [`PlatformConfig`] resolver — reads [`WORKER_URL_ENV`],
/// [`R2_BINDING_ENV`], [`KV_BINDING_ENV`], and [`DO_BINDING_ENV`] and
/// composes them into the config [`discover_providers`] consumes.
///
/// Trims whitespace and rejects blank values — an env var stamped with
/// an empty string counts as "not set" (the shape a shell `export FOO=`
/// yields).
///
/// Idempotent — call it as many times as you like from the daemon's
/// boot path, the returned config depends only on the current env
/// snapshot.
#[must_use]
pub fn platform_config_from_env() -> PlatformConfig {
    let mut cfg = PlatformConfig::new(worker_url_from_env());
    if let Some(v) = non_empty_env(R2_BINDING_ENV) {
        cfg = cfg.with_r2(v);
    }
    if let Some(v) = non_empty_env(KV_BINDING_ENV) {
        cfg = cfg.with_kv(v);
    }
    if let Some(v) = non_empty_env(DO_BINDING_ENV) {
        cfg = cfg.with_durable_object(v);
    }
    cfg
}

/// Top-level env-driven discovery entry point — the wasmos-daemon
/// boot flow calls this once after `bootstrap::init` to pick up the
/// Cloudflare platform rows this crate contributes.
///
/// Rule of emission:
///
/// * [`WORKER_URL_ENV`] alone does NOT emit rows. The worker URL only
///   describes where to reach the sibling Worker; it does not itself
///   describe which bindings the operator wired.
/// * Each of [`R2_BINDING_ENV`] / [`KV_BINDING_ENV`] / [`DO_BINDING_ENV`]
///   gates the corresponding `platform-cloudflare-*` provider row.
/// * With every binding env var unset, returns an empty vec — no fake
///   success, matching the sibling `wasmos-platform-nanos::discover_providers`
///   contract.
///
/// Idempotent — calling twice with the same env produces the same rows
/// (see `platform_config_from_env`); the daemon may re-enter the boot
/// path in dev iteration without accumulating duplicates.
#[must_use]
pub fn discover_providers_from_env() -> Vec<Provider> {
    security::discover_providers(&platform_config_from_env())
}

fn non_empty_env(var: &str) -> Option<String> {
    match env::var(var) {
        Ok(v) => {
            let t = v.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod env_tests {
    use super::*;

    #[test]
    fn default_worker_url_is_wrangler_dev() {
        assert_eq!(DEFAULT_WORKER_URL, "http://localhost:8787");
    }

    #[test]
    fn worker_url_env_constant_matches_readme() {
        assert_eq!(WORKER_URL_ENV, "WASMOS_CF_WORKER_URL");
    }

    #[test]
    fn binding_env_constants_match_documented_names() {
        // These constants land verbatim in operator docs; a rename in
        // one place without the other silently breaks the deploy README.
        assert_eq!(R2_BINDING_ENV, "WASMOS_CF_R2_BINDING");
        assert_eq!(KV_BINDING_ENV, "WASMOS_CF_KV_BINDING");
        assert_eq!(DO_BINDING_ENV, "WASMOS_CF_DO_BINDING");
    }
}
