//! `wasmos-http-provider` — the `http-server` capability, three ways.
//!
//! Task 77 (ADR-0006 §"Missing services" → `http-server`):
//!
//! > **`http-server`** — Cloudflare Workers, WASI-http, hyper via
//! > Wasmtime.
//!
//! Same Phase 8 pattern as [`wasmos_cm_provider`]: this crate is a bag
//! of factory functions producing [`Provider`] values so a builder /
//! boot orchestrator can register them into the shared
//! [`wasmos_capability::ProviderRegistry`]. The resolver picks between
//! them via its normal rank / policy pass.
//!
//! ## The three variants
//!
//! | Provider                        | Provenance                              | Runtime that hosts it |
//! |---------------------------------|-----------------------------------------|-----------------------|
//! | [`cf_workers_http_provider`]    | [`ProviderProvenance::HostInterface`]   | Cloudflare `workerd`  |
//! | [`wasi_http_provider`]          | [`ProviderProvenance::HostNative`]      | any CM engine + `wasi:http` |
//! | [`hyper_wasmtime_provider`]     | [`ProviderProvenance::HostNative`]      | native Rust + wasmtime |
//!
//! All three claim the same [`caps::HTTP_SERVER`] capability. The
//! resolver differentiates by provenance / requires / policy —
//! `wasmos-http-provider` never assumes only one is present.
//!
//! ## Runtime hint
//!
//! [`http_providers`] takes a [`RuntimeHint`] and returns the subset
//! that can actually run under that runtime. Same pattern as
//! ADR-011's native-CM pass-through: on a workerd isolate the only
//! honest provider is the CF Workers surface; on a wasmtime host you
//! get both wasmtime-shaped options; on a browser you get neither
//! (browser embedders don't serve HTTP, they consume it — the
//! `http-client` capability is a separate concern, not covered here).
//!
//! ## Trust
//!
//! Every row is [`TrustProperty::Ephemeral`] — an HTTP server is a
//! transport, not a trust root. Callers that need attested HTTP
//! (mTLS with hardware-backed key material) get it by binding the
//! resolver's `crypto.sign` pick, not by shopping in this crate.

#![no_std]
#![warn(clippy::pedantic)]
#![warn(missing_docs)]
// Doc-comment prose deliberately uses vocabulary names (WasmOS, WasmCM,
// WASI-http, hyper, Cloudflare Workers) without backticks — they are
// brand / concept nouns, not rustdoc-linkable items. Matches the
// crate-root allow pattern in `wasmos-machine` / `wasmos-runtime-provider`.
#![allow(clippy::doc_markdown)]
#![allow(clippy::module_name_repetitions)]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::vec::Vec;

use wasmos_capability::{
    CapabilityId, Provider, ProviderId, ProviderProvenance, ProviderTrust, TrustProperty,
};

// ---------------------------------------------------------------------
// Capability vocabulary
// ---------------------------------------------------------------------

/// The single capability every row in this crate claims: `http-server`.
///
/// Kept in a `caps` module for symmetry with `wasmos-security::caps` /
/// `wasmos-wasi-provider::caps` so downstream consumers use one import
/// pattern across the provider crates.
pub mod caps {
    /// The `http-server` capability — inbound HTTP handling.
    ///
    /// Spelled `http-server` (not `http.server`) to match the ADR
    /// §"Missing services" text verbatim; the resolver treats
    /// capability ids as opaque strings so the dot-vs-dash choice is
    /// purely a stylistic freeze.
    pub const HTTP_SERVER: &str = "http-server";
}

// ---------------------------------------------------------------------
// RuntimeHint (ADR-011 pattern)
// ---------------------------------------------------------------------

/// Which runtime the embedder is on. Same three categories as
/// `wasmos-wasi-provider::RuntimeHint`; kept distinct here so a change
/// in one crate's admission surface doesn't churn the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeHint {
    /// A native Rust host that owns a wasmtime engine (provision mode).
    /// Both wasmtime lanes are eligible; CF Workers is not.
    Wasmtime,
    /// A browser (or Node.js) embedder. No `http-server` row applies —
    /// browsers consume HTTP; this crate covers the serve side.
    Browser,
    /// A Cloudflare Workers isolate (`workerd`). The `HostInterface`
    /// row against the runtime's own `fetch` handler is eligible;
    /// wasmtime-shaped lanes are not.
    Workerd,
}

// ---------------------------------------------------------------------
// Provider ids + version pins
// ---------------------------------------------------------------------

/// Stable [`ProviderId`] string for the Cloudflare Workers native
/// HTTP surface.
pub const CF_WORKERS_HTTP_PROVIDER_ID: &str = "cf-workers-http";

/// Stable [`ProviderId`] string for the WASI-http host-native lane.
pub const WASI_HTTP_PROVIDER_ID: &str = "wasi-http";

/// Stable [`ProviderId`] string for the hyper-on-wasmtime lane.
pub const HYPER_WASMTIME_PROVIDER_ID: &str = "hyper-wasmtime";

/// The `wasi:http` spec version the WASI-http row targets. Sourced
/// from `~/git/wasi-rs/crates/wasi-p3-http-cm/` (the componentized
/// WASI-http tree wasi-rs ships). Bump in lock-step with the vendored
/// WIT snapshot.
pub const WASI_HTTP_VERSION: &str = "0.3.0";

/// The `hyper` crate version the wasmtime host-native lane is
/// expected to link against. Matches the pin in the workspace root
/// `Cargo.toml` (`hyper = { version = "1", ... }`).
pub const HYPER_VERSION: &str = "1";

/// The `wasmtime` crate version the hyper-on-wasmtime lane targets.
/// Matches the workspace root pin.
pub const WASMTIME_VERSION: &str = "47.0.2";

// ---------------------------------------------------------------------
// Requires vocabulary
// ---------------------------------------------------------------------

/// Cloudflare Workers presence — the workerd isolate is the runtime.
/// Same string `wasmos-runtime-provider` uses in its `RuntimeSnapshot`
/// documentation for a workerd embedder.
pub const REQ_RUNTIME_WORKERD: &str = "runtime.workerd";

/// The `component-model` capability — the WASI-http row needs a CM
/// engine to bind its resource types.
pub const REQ_COMPONENT_MODEL: &str = "component-model";

/// The `wasi.io.streams` prerequisite — WASI-http hangs its request /
/// response bodies off `wasi:io/streams`. Matches
/// `wasmos-wasi-provider::caps::IO_STREAMS`.
pub const REQ_WASI_IO_STREAMS: &str = "wasi.io.streams";

/// The `engine.wasmtime` prerequisite for the hyper-on-wasmtime lane
/// — same string `wasmos-cm-provider::native_cm_component_model_provider`
/// stamps for its own native-CM row.
pub const REQ_ENGINE_WASMTIME: &str = "engine.wasmtime";

/// The `tokio-runtime` prerequisite for the hyper-on-wasmtime lane.
/// Free-form capability name; the outer Rust embedder's boot
/// sequence is expected to register a `runtime-provider` row for it
/// (the workspace root `Cargo.toml` pulls `tokio = { version = "1",
/// features = ["time", "rt"] }` for the async host handlers, so this
/// prerequisite is satisfied whenever the wasmos-runtime embedder
/// pattern is in use).
pub const REQ_TOKIO_RUNTIME: &str = "tokio-runtime";

// ---------------------------------------------------------------------
// Factory functions
// ---------------------------------------------------------------------

fn cap(id: &str) -> CapabilityId {
    CapabilityId::new(id).expect(
        "wasmos-http-provider: capability id must be a compile-time constant \
         satisfying CapabilityId::new (bug — check the caps module)",
    )
}

fn pid(id: &str) -> ProviderId {
    ProviderId::new(id).expect(
        "wasmos-http-provider: provider id must be a compile-time constant \
         satisfying ProviderId::new (bug — check the *_PROVIDER_ID consts)",
    )
}

/// Build the Cloudflare Workers native `http-server` provider.
///
/// Shape:
///
/// * `id` = [`CF_WORKERS_HTTP_PROVIDER_ID`]
/// * `capability` = [`caps::HTTP_SERVER`]
/// * `provenance` = [`ProviderProvenance::HostInterface`] — the
///   workerd runtime satisfies the `http-server` contract; wasmos
///   doesn't know or care about the underlying implementation.
/// * `trust` = [`TrustProperty::Ephemeral`]
/// * `requires` = `[runtime.workerd]`
/// * `configuration` = `lane=cf-workers`
///
/// # Panics
///
/// Only if the compile-time [`caps`] / provider-id constants fail
/// [`CapabilityId::new`] / [`ProviderId::new`] — guarded by the
/// vocabulary test in `tests`.
#[must_use]
pub fn cf_workers_http_provider() -> Provider {
    Provider::new(
        pid(CF_WORKERS_HTTP_PROVIDER_ID),
        cap(caps::HTTP_SERVER),
        ProviderProvenance::HostInterface,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Ephemeral))
    .with_requires(cap(REQ_RUNTIME_WORKERD))
    .with_configuration("lane", "cf-workers")
    .with_configuration("surface", "fetch-handler")
}

/// Build the WASI-http host-native `http-server` provider.
///
/// Shape:
///
/// * `id` = [`WASI_HTTP_PROVIDER_ID`]
/// * `capability` = [`caps::HTTP_SERVER`]
/// * `provenance` = [`ProviderProvenance::HostNative`] — the outer
///   embedder's `wasi:http` bindings are compiled in-process.
/// * `trust` = [`TrustProperty::Ephemeral`]
/// * `requires` = `[component-model, wasi.io.streams]`
/// * `version` = [`WASI_HTTP_VERSION`] (the wasi-http spec)
/// * `configuration` = `lane=wasi-http`, `spec=<version>`
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see
/// [`cf_workers_http_provider`].
#[must_use]
pub fn wasi_http_provider() -> Provider {
    Provider::new(
        pid(WASI_HTTP_PROVIDER_ID),
        cap(caps::HTTP_SERVER),
        ProviderProvenance::HostNative,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Ephemeral))
    .with_version(WASI_HTTP_VERSION)
    .with_requires(cap(REQ_COMPONENT_MODEL))
    .with_requires(cap(REQ_WASI_IO_STREAMS))
    .with_configuration("lane", "wasi-http")
    .with_configuration("spec", WASI_HTTP_VERSION)
}

/// Build the hyper-on-wasmtime native `http-server` provider.
///
/// Shape:
///
/// * `id` = [`HYPER_WASMTIME_PROVIDER_ID`]
/// * `capability` = [`caps::HTTP_SERVER`]
/// * `provenance` = [`ProviderProvenance::HostNative`] — the outer
///   Rust embedder links hyper + wasmtime directly.
/// * `trust` = [`TrustProperty::Ephemeral`]
/// * `requires` = `[engine.wasmtime, tokio-runtime]`
/// * `version` = [`HYPER_VERSION`]
/// * `configuration` = `lane=hyper-wasmtime`,
///   `hyper=<version>`, `wasmtime=<version>`
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see
/// [`cf_workers_http_provider`].
#[must_use]
pub fn hyper_wasmtime_provider() -> Provider {
    Provider::new(
        pid(HYPER_WASMTIME_PROVIDER_ID),
        cap(caps::HTTP_SERVER),
        ProviderProvenance::HostNative,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Ephemeral))
    .with_version(HYPER_VERSION)
    .with_requires(cap(REQ_ENGINE_WASMTIME))
    .with_requires(cap(REQ_TOKIO_RUNTIME))
    .with_configuration("lane", "hyper-wasmtime")
    .with_configuration("hyper", HYPER_VERSION)
    .with_configuration("wasmtime", WASMTIME_VERSION)
}

// ---------------------------------------------------------------------
// Discovery helper
// ---------------------------------------------------------------------

/// The subset of `http-server` providers appropriate for `hint`, in a
/// deterministic order.
///
/// * [`RuntimeHint::Wasmtime`] returns both wasmtime-shaped rows —
///   `wasi-http` first (portable-ish, spec-shaped) and `hyper-wasmtime`
///   second (native, faster). The resolver's rank pass picks between
///   them; insertion order becomes the deterministic tie-break.
/// * [`RuntimeHint::Workerd`] returns only [`cf_workers_http_provider`].
/// * [`RuntimeHint::Browser`] returns the empty vector — browsers do
///   not serve HTTP.
///
/// Callers that want *all* rows regardless of hint (e.g. a config
/// dump) get them by calling each factory directly; there is no
/// `all_http_providers()` helper because a resolver seeing a
/// workerd-only row on a wasmtime host would emit a misleading pick.
#[must_use]
pub fn http_providers(hint: RuntimeHint) -> Vec<Provider> {
    let mut out = Vec::new();
    match hint {
        RuntimeHint::Wasmtime => {
            out.push(wasi_http_provider());
            out.push(hyper_wasmtime_provider());
        }
        RuntimeHint::Workerd => {
            out.push(cf_workers_http_provider());
        }
        RuntimeHint::Browser => {}
    }
    out
}

/// Convenience: run [`http_providers`] and register every row into the
/// caller's [`wasmos_capability::ProviderRegistry`].
///
/// Returns the number of rows registered.
pub fn register_discovered(
    hint: RuntimeHint,
    registry: &mut wasmos_capability::ProviderRegistry,
) -> usize {
    let rows = http_providers(hint);
    let n = rows.len();
    for row in rows {
        registry.register(row);
    }
    n
}

// ---------------------------------------------------------------------
// Compile-time invariant — three named providers stay named.
// ---------------------------------------------------------------------

const _: () = {
    // Each id is a non-empty ASCII string; the trio is what task 77
    // called out by name. If someone renames one, they need to make
    // the intent explicit here — the tests below also freeze the
    // strings on the outside.
    assert!(!CF_WORKERS_HTTP_PROVIDER_ID.is_empty());
    assert!(!WASI_HTTP_PROVIDER_ID.is_empty());
    assert!(!HYPER_WASMTIME_PROVIDER_ID.is_empty());
};

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use wasmos_capability::ProviderRegistry;

    fn cid(s: &str) -> CapabilityId {
        CapabilityId::new(s).unwrap()
    }

    #[test]
    fn caps_vocabulary_is_grammar_valid() {
        assert!(CapabilityId::new(caps::HTTP_SERVER).is_ok());
        for r in [
            REQ_RUNTIME_WORKERD,
            REQ_COMPONENT_MODEL,
            REQ_WASI_IO_STREAMS,
            REQ_ENGINE_WASMTIME,
            REQ_TOKIO_RUNTIME,
        ] {
            assert!(CapabilityId::new(r).is_ok(), "{r} rejected by CapabilityId");
        }
    }

    #[test]
    fn cf_workers_row_shape() {
        let p = cf_workers_http_provider();
        assert_eq!(p.id.as_str(), CF_WORKERS_HTTP_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), caps::HTTP_SERVER);
        assert_eq!(p.provenance, ProviderProvenance::HostInterface);
        assert!(p.trust.contains(TrustProperty::Ephemeral));
        assert_eq!(p.requires.len(), 1);
        assert_eq!(p.requires[0].as_str(), REQ_RUNTIME_WORKERD);
        assert_eq!(
            p.configuration.get("lane").map(String::as_str),
            Some("cf-workers")
        );
    }

    #[test]
    fn wasi_http_row_shape() {
        let p = wasi_http_provider();
        assert_eq!(p.id.as_str(), WASI_HTTP_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), caps::HTTP_SERVER);
        assert_eq!(p.provenance, ProviderProvenance::HostNative);
        assert!(p.trust.contains(TrustProperty::Ephemeral));
        assert_eq!(p.version.as_deref(), Some(WASI_HTTP_VERSION));
        // Two requires: component-model + wasi.io.streams.
        assert_eq!(p.requires.len(), 2);
        assert!(p.requires.iter().any(|c| c.as_str() == REQ_COMPONENT_MODEL));
        assert!(p.requires.iter().any(|c| c.as_str() == REQ_WASI_IO_STREAMS));
    }

    #[test]
    fn hyper_wasmtime_row_shape() {
        let p = hyper_wasmtime_provider();
        assert_eq!(p.id.as_str(), HYPER_WASMTIME_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), caps::HTTP_SERVER);
        assert_eq!(p.provenance, ProviderProvenance::HostNative);
        assert!(p.trust.contains(TrustProperty::Ephemeral));
        assert_eq!(p.version.as_deref(), Some(HYPER_VERSION));
        assert!(p.requires.iter().any(|c| c.as_str() == REQ_ENGINE_WASMTIME));
        assert!(p.requires.iter().any(|c| c.as_str() == REQ_TOKIO_RUNTIME));
        assert_eq!(
            p.configuration.get("wasmtime").map(String::as_str),
            Some(WASMTIME_VERSION),
        );
    }

    #[test]
    fn every_row_is_ephemeral() {
        for p in [
            cf_workers_http_provider(),
            wasi_http_provider(),
            hyper_wasmtime_provider(),
        ] {
            assert!(
                p.trust.contains(TrustProperty::Ephemeral),
                "{} must be Ephemeral (HTTP transport, not trust root)",
                p.id,
            );
            assert!(!p.trust.contains(TrustProperty::Persistent));
        }
    }

    #[test]
    fn provenance_matrix_matches_task_77() {
        assert_eq!(
            cf_workers_http_provider().provenance,
            ProviderProvenance::HostInterface
        );
        assert_eq!(
            wasi_http_provider().provenance,
            ProviderProvenance::HostNative
        );
        assert_eq!(
            hyper_wasmtime_provider().provenance,
            ProviderProvenance::HostNative
        );
    }

    #[test]
    fn http_providers_wasmtime_hint_returns_both_wasmtime_rows() {
        let rows = http_providers(RuntimeHint::Wasmtime);
        assert_eq!(rows.len(), 2);
        // wasi-http first, hyper-wasmtime second — insertion order
        // becomes the deterministic tie-break.
        assert_eq!(rows[0].id.as_str(), WASI_HTTP_PROVIDER_ID);
        assert_eq!(rows[1].id.as_str(), HYPER_WASMTIME_PROVIDER_ID);
    }

    #[test]
    fn http_providers_workerd_hint_returns_cf_only() {
        let rows = http_providers(RuntimeHint::Workerd);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_str(), CF_WORKERS_HTTP_PROVIDER_ID);
    }

    #[test]
    fn http_providers_browser_hint_returns_empty() {
        let rows = http_providers(RuntimeHint::Browser);
        assert!(rows.is_empty(), "browsers consume HTTP; no http-server row");
    }

    #[test]
    fn http_providers_are_deterministic() {
        for h in [
            RuntimeHint::Wasmtime,
            RuntimeHint::Workerd,
            RuntimeHint::Browser,
        ] {
            let a = http_providers(h);
            let b = http_providers(h);
            assert_eq!(a, b);
        }
    }

    #[test]
    fn all_registered_rows_visible_under_http_server_capability() {
        let mut reg = ProviderRegistry::new();
        reg.register(cf_workers_http_provider());
        reg.register(wasi_http_provider());
        reg.register(hyper_wasmtime_provider());
        let rows = reg.providers_for(&cid(caps::HTTP_SERVER));
        assert_eq!(rows.len(), 3);
        // Insertion order preserved end-to-end.
        assert_eq!(rows[0].id.as_str(), CF_WORKERS_HTTP_PROVIDER_ID);
        assert_eq!(rows[1].id.as_str(), WASI_HTTP_PROVIDER_ID);
        assert_eq!(rows[2].id.as_str(), HYPER_WASMTIME_PROVIDER_ID);
    }

    #[test]
    fn register_discovered_returns_row_count() {
        let mut reg = ProviderRegistry::new();
        let n = register_discovered(RuntimeHint::Wasmtime, &mut reg);
        assert_eq!(n, 2);
        assert!(reg.has_provider_for(&cid(caps::HTTP_SERVER)));
    }

    #[test]
    fn provider_id_strings_are_pinned() {
        // A rename here means every consumer of these constants (log
        // lines, policy files, docs, sibling providers referencing the
        // provider in a rank rule) has to move in lock-step.
        assert_eq!(CF_WORKERS_HTTP_PROVIDER_ID, "cf-workers-http");
        assert_eq!(WASI_HTTP_PROVIDER_ID, "wasi-http");
        assert_eq!(HYPER_WASMTIME_PROVIDER_ID, "hyper-wasmtime");
        assert_eq!(caps::HTTP_SERVER, "http-server");
    }

    #[test]
    fn hint_variants_are_exhaustively_covered() {
        // If someone adds a fourth RuntimeHint variant, http_providers
        // won't compile without a decision on its behaviour — that's
        // by design. This test just documents the current three.
        for h in [
            RuntimeHint::Wasmtime,
            RuntimeHint::Browser,
            RuntimeHint::Workerd,
        ] {
            let _ = http_providers(h);
        }
    }
}
