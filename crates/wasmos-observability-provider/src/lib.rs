//! `wasmos-observability-provider` — telemetry / metrics / tracing
//! as capability providers.
//!
//! Task 77 (ADR-0006 §"Missing services" → `observability`):
//!
//! > **`observability`** — telemetry/metrics; not scoped to Phase 1-4.
//!
//! Same Phase 8 pattern as [`wasmos_cm_provider`]: this crate is a bag
//! of factory functions producing [`Provider`] values.
//!
//! ## Three capabilities, three concrete providers
//!
//! | Provider                    | Provenance                              | Backing surface                          |
//! |-----------------------------|-----------------------------------------|------------------------------------------|
//! | [`otlp_provider`]           | [`ProviderProvenance::HostInterface`]   | OpenTelemetry OTLP endpoint              |
//! | [`prometheus_provider`]     | [`ProviderProvenance::HostNative`]      | Prometheus scrape endpoint on wasi-http  |
//! | [`stderr_logger_provider`]  | [`ProviderProvenance::WasmosService`]   | write-to-stderr fallback                 |
//!
//! The capability vocabulary this crate speaks:
//!
//! * [`caps::METRICS`] — dimensional counters / gauges / histograms
//!   (the OTel + Prometheus surface).
//! * [`caps::TRACING`] — spans and span context propagation (OTel).
//! * [`caps::LOGS`] — structured event logs. **Distinct from
//!   `bootstrap-log`**, which is `wasmos-bootstrap-log`'s boot-only
//!   `WasmosService` and *not* a rehostable observability sink.
//!
//! Each of the three providers claims one primary capability and
//! cross-lists the others under `provides` when it actually covers
//! them (OTLP covers all three; Prometheus covers metrics only;
//! stderr covers logs only).
//!
//! ## Trust
//!
//! [`TrustProperty::Ephemeral`] for all rows by default. OTLP flips
//! to [`TrustProperty::Persistent`] when the [`OtlpOptions::buffer_to_disk`]
//! flag is on — because the buffer file survives the process and any
//! not-yet-flushed telemetry with it. Prometheus and stderr never
//! carry `Persistent`: the scrape endpoint is live-only, and stderr
//! is a `File` descriptor whose data-durability semantics belong to
//! the outer host, not wasmos.

#![no_std]
#![warn(clippy::pedantic)]
#![warn(missing_docs)]
// Doc-comment prose deliberately uses vocabulary names (WasmOS, OTel,
// OTLP, Prometheus, WasmosService) without backticks — they are brand /
// concept nouns, not rustdoc-linkable items. Matches the crate-root
// allow pattern in `wasmos-machine` / `wasmos-runtime-provider`.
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

/// Namespaced [`CapabilityId`] strings this crate produces providers
/// for. Kept in a `caps` module for symmetry with the other provider
/// crates.
///
/// The three names carve the observability surface into the three axes
/// OTel itself uses (metrics, tracing, logs). A resolver policy that
/// admits metrics but forbids tracing (privacy-conscious deployments)
/// has one string per axis to speak against.
pub mod caps {
    /// Dimensional counters / gauges / histograms.
    pub const METRICS: &str = "observability.metrics";
    /// Distributed tracing (spans + context propagation).
    pub const TRACING: &str = "observability.tracing";
    /// Structured event logs (application logs, not the
    /// bootstrap-log `WasmosService` — that one is boot-only and
    /// owned by `wasmos-bootstrap-log`).
    pub const LOGS: &str = "observability.logs";
}

/// The full [`caps`] vocabulary in a stable order.
pub const OBSERVABILITY_CAPS: &[&str] = &[caps::METRICS, caps::TRACING, caps::LOGS];

// ---------------------------------------------------------------------
// Provider ids + version pins
// ---------------------------------------------------------------------

/// Stable [`ProviderId`] string for the OTLP row.
pub const OTLP_PROVIDER_ID: &str = "otlp";

/// Stable [`ProviderId`] string for the Prometheus scrape-endpoint row.
pub const PROMETHEUS_PROVIDER_ID: &str = "prometheus";

/// Stable [`ProviderId`] string for the stderr-fallback logger row.
pub const STDERR_LOGGER_PROVIDER_ID: &str = "wasmos-stderr-logger";

/// The OTel OTLP wire version this row targets. OTLP 1.0.0 is the
/// stable release used by every OpenTelemetry SDK 1.x — freezing it
/// here means a resolver policy that pins by version has one string
/// to reference.
pub const OTLP_VERSION: &str = "1.0.0";

/// The Prometheus text-exposition format this row emits. `0.0.4` is
/// the stable format shipped by every Prometheus scraper today.
pub const PROMETHEUS_FORMAT_VERSION: &str = "0.0.4";

// ---------------------------------------------------------------------
// Requires vocabulary
// ---------------------------------------------------------------------

/// The `http-server` prerequisite — Prometheus needs an HTTP surface
/// to serve `/metrics` on. Matches `wasmos-http-provider::caps::HTTP_SERVER`.
pub const REQ_HTTP_SERVER: &str = "http-server";

/// The `wasi.io.streams` prerequisite — the stderr fallback logger
/// writes to a byte stream. Matches `wasmos-wasi-provider::caps::IO_STREAMS`.
pub const REQ_WASI_IO_STREAMS: &str = "wasi.io.streams";

/// The `wasi.filesystem` prerequisite for OTLP when `buffer_to_disk`
/// is on — buffering writes an on-disk queue.
/// Matches `wasmos-wasi-provider::caps::FILESYSTEM`.
pub const REQ_WASI_FILESYSTEM: &str = "wasi.filesystem";

// ---------------------------------------------------------------------
// OTLP
// ---------------------------------------------------------------------

/// Configuration knobs for [`otlp_provider`].
///
/// `endpoint` is opaque to this crate — the resolver / boot orchestrator
/// stashes it in the provider's `configuration` map so the OTel
/// exporter sees it at wire-up time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OtlpOptions {
    /// When true, the row carries [`TrustProperty::Persistent`] and
    /// declares `wasi.filesystem` as a required prerequisite — the
    /// on-disk buffer survives the process.
    pub buffer_to_disk: bool,
}

fn cap(id: &str) -> CapabilityId {
    CapabilityId::new(id).expect(
        "wasmos-observability-provider: capability id must be a compile-time constant \
         satisfying CapabilityId::new (bug — check the caps module)",
    )
}

fn pid(id: &str) -> ProviderId {
    ProviderId::new(id).expect(
        "wasmos-observability-provider: provider id must be a compile-time constant \
         satisfying ProviderId::new (bug — check the *_PROVIDER_ID consts)",
    )
}

/// Build the OTLP `observability.metrics` / `tracing` / `logs`
/// [`Provider`] set.
///
/// A single OTLP endpoint covers all three axes, so we return one
/// primary row (metrics) with tracing + logs cross-listed under
/// `provides`, plus companion rows so a resolver query by tracing or
/// logs capability finds a match.
///
/// Provenance is [`ProviderProvenance::HostInterface`] — the outer
/// embedder wires the exporter; wasmos never touches the network path.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see
/// [`stderr_logger_provider`].
#[must_use]
pub fn otlp_provider(options: OtlpOptions) -> Vec<Provider> {
    let trust = if options.buffer_to_disk {
        ProviderTrust::only(TrustProperty::Persistent)
    } else {
        ProviderTrust::only(TrustProperty::Ephemeral)
    };

    let build = |primary: &str, extras: &[&str]| -> Provider {
        let mut p = Provider::new(
            pid(OTLP_PROVIDER_ID),
            cap(primary),
            ProviderProvenance::HostInterface,
        )
        .with_trust(trust)
        .with_version(OTLP_VERSION)
        .with_configuration("lane", "otlp")
        .with_configuration("wire", OTLP_VERSION)
        .with_configuration(
            "buffer",
            if options.buffer_to_disk {
                "disk"
            } else {
                "memory"
            },
        );
        for e in extras {
            p = p.with_provides(cap(e));
        }
        if options.buffer_to_disk {
            p = p.with_requires(cap(REQ_WASI_FILESYSTEM));
        }
        p
    };

    alloc::vec![
        build(caps::METRICS, &[caps::TRACING, caps::LOGS]),
        build(caps::TRACING, &[caps::METRICS, caps::LOGS]),
        build(caps::LOGS, &[caps::METRICS, caps::TRACING]),
    ]
}

// ---------------------------------------------------------------------
// Prometheus
// ---------------------------------------------------------------------

/// Build the Prometheus `observability.metrics` [`Provider`].
///
/// Prometheus is pull-based: the outer embedder binds an HTTP handler
/// on `/metrics` and Prometheus scrapes it. That means this row
/// depends on the `http-server` capability — the resolver's
/// requires-graph will bind it to whichever HTTP row
/// [`wasmos_http_provider`] wound up producing.
///
/// Provenance is [`ProviderProvenance::HostNative`] — the metrics
/// registry lives in-process; Prometheus is not a separate service.
/// Trust is [`TrustProperty::Ephemeral`]; the scrape endpoint is
/// live-only, never persisted by wasmos.
///
/// Prometheus does not cover tracing or logs; those `caps` do not
/// appear in `provides`.
///
/// # Panics
///
/// Only on static-vocabulary invariant violation — see
/// [`stderr_logger_provider`].
#[must_use]
pub fn prometheus_provider() -> Provider {
    Provider::new(
        pid(PROMETHEUS_PROVIDER_ID),
        cap(caps::METRICS),
        ProviderProvenance::HostNative,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Ephemeral))
    .with_version(PROMETHEUS_FORMAT_VERSION)
    .with_requires(cap(REQ_HTTP_SERVER))
    .with_configuration("lane", "prometheus")
    .with_configuration("model", "pull")
    .with_configuration("format", PROMETHEUS_FORMAT_VERSION)
}

// ---------------------------------------------------------------------
// stderr fallback logger
// ---------------------------------------------------------------------

/// Build the stderr-fallback `observability.logs` [`Provider`].
///
/// The simplest sink there is: write structured log records to stderr
/// via `wasi:io/streams`. Ships as `WasmosService` provenance — this
/// row *is* the wasmos-authored fallback the design keeps around so a
/// bootstrap that admits observability but has no OTLP or Prometheus
/// row still has *some* provider to pick.
///
/// Trust is [`TrustProperty::Ephemeral`] — stderr's durability is not
/// wasmos's concern.
///
/// Prerequisite: `wasi.io.streams` (the byte-stream ABI stderr sits
/// on).
///
/// # Panics
///
/// Only if the compile-time [`caps`] / provider-id constants fail
/// [`CapabilityId::new`] / [`ProviderId::new`] — guarded by the
/// vocabulary test in `tests`.
#[must_use]
pub fn stderr_logger_provider() -> Provider {
    Provider::new(
        pid(STDERR_LOGGER_PROVIDER_ID),
        cap(caps::LOGS),
        ProviderProvenance::WasmosService,
    )
    .with_trust(ProviderTrust::only(TrustProperty::Ephemeral))
    .with_version("0.1.0")
    .with_requires(cap(REQ_WASI_IO_STREAMS))
    .with_configuration("lane", "stderr")
    .with_configuration("format", "jsonl")
}

// ---------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------

/// Options for [`discover_observability_providers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ObservabilityDiscoveryOptions {
    /// When true, an OTLP row is included in discovery.
    pub otlp_present: bool,
    /// When true, a Prometheus row is included.
    pub prometheus_present: bool,
    /// Passed through to [`otlp_provider`] when `otlp_present` is on.
    pub otlp: OtlpOptions,
}

/// Enumerate every observability provider that should be considered
/// by the resolver on this boot, in a deterministic order:
///
/// 1. OTLP rows (if present) — highest-fidelity backend.
/// 2. Prometheus row (if present) — metrics only.
/// 3. Stderr-fallback logger — always present.
///
/// The strongest backend first mirrors `wasmos-security`'s ordering:
/// the resolver's insertion-order tie-break lands on the highest-
/// fidelity provider by default, and the software fallback stays
/// available as a last-resort pick.
#[must_use]
pub fn discover_observability_providers(options: ObservabilityDiscoveryOptions) -> Vec<Provider> {
    let mut out = Vec::new();
    if options.otlp_present {
        out.extend(otlp_provider(options.otlp));
    }
    if options.prometheus_present {
        out.push(prometheus_provider());
    }
    out.push(stderr_logger_provider());
    out
}

/// Convenience: run [`discover_observability_providers`] and register
/// every row into the caller's [`wasmos_capability::ProviderRegistry`].
///
/// Returns the number of rows registered.
pub fn register_discovered(
    options: ObservabilityDiscoveryOptions,
    registry: &mut wasmos_capability::ProviderRegistry,
) -> usize {
    let rows = discover_observability_providers(options);
    let n = rows.len();
    for row in rows {
        registry.register(row);
    }
    n
}

// ---------------------------------------------------------------------
// Compile-time floor
// ---------------------------------------------------------------------

const _: () = {
    assert!(
        OBSERVABILITY_CAPS.len() >= 3,
        "OBSERVABILITY_CAPS lost an entry; metrics + tracing + logs is the floor",
    );
    assert!(!OTLP_PROVIDER_ID.is_empty());
    assert!(!PROMETHEUS_PROVIDER_ID.is_empty());
    assert!(!STDERR_LOGGER_PROVIDER_ID.is_empty());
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
        for c in OBSERVABILITY_CAPS {
            assert!(CapabilityId::new(*c).is_ok(), "{c} rejected");
        }
        for r in [REQ_HTTP_SERVER, REQ_WASI_IO_STREAMS, REQ_WASI_FILESYSTEM] {
            assert!(CapabilityId::new(r).is_ok(), "{r} rejected");
        }
    }

    #[test]
    fn otlp_row_covers_all_three_axes() {
        let rows = otlp_provider(OtlpOptions::default());
        assert_eq!(rows.len(), 3);
        let primaries: Vec<&str> = rows.iter().map(|r| r.capability.as_str()).collect();
        assert!(primaries.contains(&caps::METRICS));
        assert!(primaries.contains(&caps::TRACING));
        assert!(primaries.contains(&caps::LOGS));
        for r in &rows {
            assert_eq!(r.provenance, ProviderProvenance::HostInterface);
            assert_eq!(r.id.as_str(), OTLP_PROVIDER_ID);
            assert!(r.trust.contains(TrustProperty::Ephemeral));
            assert!(!r.trust.contains(TrustProperty::Persistent));
        }
    }

    #[test]
    fn otlp_row_cross_lists_the_other_two_axes_under_provides() {
        let rows = otlp_provider(OtlpOptions::default());
        let metrics = rows
            .iter()
            .find(|r| r.capability.as_str() == caps::METRICS)
            .unwrap();
        // The primary is metrics; provides carries tracing + logs.
        assert!(metrics.provides.iter().any(|c| c.as_str() == caps::TRACING));
        assert!(metrics.provides.iter().any(|c| c.as_str() == caps::LOGS));
    }

    #[test]
    fn otlp_buffer_to_disk_flips_trust_and_adds_filesystem_req() {
        let rows = otlp_provider(OtlpOptions {
            buffer_to_disk: true,
        });
        for r in &rows {
            assert!(r.trust.contains(TrustProperty::Persistent));
            assert!(!r.trust.contains(TrustProperty::Ephemeral));
            assert!(
                r.requires.iter().any(|c| c.as_str() == REQ_WASI_FILESYSTEM),
                "buffer_to_disk row must declare wasi.filesystem prerequisite",
            );
            assert_eq!(
                r.configuration.get("buffer").map(String::as_str),
                Some("disk")
            );
        }
    }

    #[test]
    fn otlp_without_buffer_has_no_filesystem_req() {
        let rows = otlp_provider(OtlpOptions::default());
        for r in &rows {
            assert!(!r.requires.iter().any(|c| c.as_str() == REQ_WASI_FILESYSTEM));
            assert_eq!(
                r.configuration.get("buffer").map(String::as_str),
                Some("memory")
            );
        }
    }

    #[test]
    fn prometheus_row_shape() {
        let p = prometheus_provider();
        assert_eq!(p.id.as_str(), PROMETHEUS_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), caps::METRICS);
        assert_eq!(p.provenance, ProviderProvenance::HostNative);
        assert!(p.trust.contains(TrustProperty::Ephemeral));
        assert!(p.requires.iter().any(|c| c.as_str() == REQ_HTTP_SERVER));
        assert_eq!(p.version.as_deref(), Some(PROMETHEUS_FORMAT_VERSION));
    }

    #[test]
    fn prometheus_row_does_not_claim_tracing_or_logs() {
        let p = prometheus_provider();
        assert!(p.provides.iter().all(|c| c.as_str() != caps::TRACING));
        assert!(p.provides.iter().all(|c| c.as_str() != caps::LOGS));
    }

    #[test]
    fn stderr_logger_row_shape() {
        let p = stderr_logger_provider();
        assert_eq!(p.id.as_str(), STDERR_LOGGER_PROVIDER_ID);
        assert_eq!(p.capability.as_str(), caps::LOGS);
        assert_eq!(p.provenance, ProviderProvenance::WasmosService);
        assert!(p.trust.contains(TrustProperty::Ephemeral));
        assert!(!p.trust.contains(TrustProperty::Persistent));
        assert!(p.requires.iter().any(|c| c.as_str() == REQ_WASI_IO_STREAMS));
    }

    #[test]
    fn stderr_logger_is_always_present_in_discovery() {
        for opts in [
            ObservabilityDiscoveryOptions::default(),
            ObservabilityDiscoveryOptions {
                otlp_present: true,
                prometheus_present: false,
                ..Default::default()
            },
            ObservabilityDiscoveryOptions {
                otlp_present: false,
                prometheus_present: true,
                ..Default::default()
            },
            ObservabilityDiscoveryOptions {
                otlp_present: true,
                prometheus_present: true,
                ..Default::default()
            },
        ] {
            let rows = discover_observability_providers(opts);
            assert!(
                rows.iter()
                    .any(|r| r.id.as_str() == STDERR_LOGGER_PROVIDER_ID),
                "stderr fallback missing (opts={opts:?})",
            );
        }
    }

    #[test]
    fn discovery_insertion_order_places_otlp_first_then_prometheus_then_stderr() {
        let rows = discover_observability_providers(ObservabilityDiscoveryOptions {
            otlp_present: true,
            prometheus_present: true,
            ..Default::default()
        });
        // OTLP emits 3 rows (metrics, tracing, logs) before prometheus.
        assert_eq!(rows[0].id.as_str(), OTLP_PROVIDER_ID);
        assert_eq!(rows[1].id.as_str(), OTLP_PROVIDER_ID);
        assert_eq!(rows[2].id.as_str(), OTLP_PROVIDER_ID);
        assert_eq!(rows[3].id.as_str(), PROMETHEUS_PROVIDER_ID);
        assert_eq!(rows[4].id.as_str(), STDERR_LOGGER_PROVIDER_ID);
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn discovery_no_backends_leaves_only_stderr() {
        let rows = discover_observability_providers(ObservabilityDiscoveryOptions::default());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_str(), STDERR_LOGGER_PROVIDER_ID);
    }

    #[test]
    fn discovery_is_deterministic() {
        let opts = ObservabilityDiscoveryOptions {
            otlp_present: true,
            prometheus_present: true,
            otlp: OtlpOptions {
                buffer_to_disk: true,
            },
        };
        let a = discover_observability_providers(opts);
        let b = discover_observability_providers(opts);
        assert_eq!(a, b);
    }

    #[test]
    fn provenance_matrix_matches_task_77() {
        let otlp = otlp_provider(OtlpOptions::default());
        assert_eq!(otlp[0].provenance, ProviderProvenance::HostInterface);
        assert_eq!(
            prometheus_provider().provenance,
            ProviderProvenance::HostNative
        );
        assert_eq!(
            stderr_logger_provider().provenance,
            ProviderProvenance::WasmosService
        );
    }

    #[test]
    fn caps_constants_string_content_pinned() {
        assert_eq!(caps::METRICS, "observability.metrics");
        assert_eq!(caps::TRACING, "observability.tracing");
        assert_eq!(caps::LOGS, "observability.logs");
    }

    #[test]
    fn provider_id_strings_are_pinned() {
        assert_eq!(OTLP_PROVIDER_ID, "otlp");
        assert_eq!(PROMETHEUS_PROVIDER_ID, "prometheus");
        assert_eq!(STDERR_LOGGER_PROVIDER_ID, "wasmos-stderr-logger");
    }

    #[test]
    fn register_discovered_returns_row_count_and_covers_all_caps() {
        let mut reg = ProviderRegistry::new();
        let n = register_discovered(
            ObservabilityDiscoveryOptions {
                otlp_present: true,
                prometheus_present: true,
                ..Default::default()
            },
            &mut reg,
        );
        // OTLP: 3 rows. Prometheus: 1 row. stderr: 1 row.
        assert_eq!(n, 5);
        for c in OBSERVABILITY_CAPS {
            assert!(reg.has_provider_for(&cid(c)), "no provider for {c}");
        }
    }

    #[test]
    fn every_row_carries_lane_configuration_key() {
        let rows = discover_observability_providers(ObservabilityDiscoveryOptions {
            otlp_present: true,
            prometheus_present: true,
            ..Default::default()
        });
        for r in &rows {
            assert!(
                r.configuration.get("lane").map(String::as_str).is_some(),
                "row {} missing `lane` configuration key",
                r.id,
            );
        }
    }

    #[test]
    fn logs_capability_is_distinct_from_bootstrap_log() {
        // Guard against someone reusing "bootstrap-log" (which belongs
        // to wasmos-bootstrap-log) for the observability logs sink.
        assert_ne!(caps::LOGS, "bootstrap-log");
        assert_eq!(caps::LOGS, "observability.logs");
    }
}
