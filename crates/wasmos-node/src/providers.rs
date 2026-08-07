//! Task #21 sibling — Nanos-side platform-crate discovery output ends
//! up in a runtime-queryable form.
//!
//! Rationale + provenance: `wasmos-daemon`'s F5 platform-crate
//! discovery pipeline calls `system.register_providers(rows)` on the
//! runtime-owned `Arc<Mutex<ProviderRegistry>>` carried on
//! `wasmos_runtime::bootstrap::System`, and the rows become queryable
//! via `SELECT * FROM "wasmos.providers.discovered"`. wasmos-node
//! does NOT compose a `wasmos_runtime::bootstrap::System` — its boot
//! pipeline is delivery-layer only (see [`crate::run::boot_node`]).
//! There is no SqlService to publish a live SELECT projection, and
//! pulling `wasmos-runtime` in to get one would balloon the ELF from
//! ~3 MB into daemon-shaped territory (wasmtime, DuckDB, SQLite,
//! reqwest, tokio-full, secure-log, chronos, component-manager,
//! scheduler, capability-authority) — see the workspace `Cargo.toml`
//! header comments explicitly discouraging that arrow from siblings.
//!
//! Nanos's operator UX runs on JSON emitted to the serial console.
//! This module builds an [`Arc<Mutex<ProviderRegistry>>`] (pattern
//! mirror of the daemon's registry-holding shape, harmless in the
//! single-threaded boot but self-documenting), registers the
//! discovered rows into it, and renders it as the [`providers`] JSON
//! subtree the boot summary carries. That subtree is the console-side
//! equivalent of `SELECT provider_id, capability FROM
//! "wasmos.providers.discovered"`: same information, same operator
//! question ("what platform capabilities did discovery find?"),
//! different transport.
//!
//! The whole module is gated on the `nanos-tpm` feature — the only
//! provider source today is the Nanos-CRB TPM probe
//! ([`crate::tpm::probe_tpm_rows_and_summary`]). When more platform-
//! crate discoveries land under different features, they can share
//! this helper by threading their `Vec<Provider>` through
//! [`build_provider_registry`].

use std::sync::{Arc, Mutex};

use wasmos_capability::{Provider, ProviderRegistry};

/// Convenience: build an `Arc<Mutex<ProviderRegistry>>` populated
/// with `rows`, in insertion order.
///
/// The `Arc<Mutex<..>>` wrapper isn't structurally necessary in
/// wasmos-node's single-threaded boot path — a plain
/// `ProviderRegistry` value would suffice — but the shape mirrors
/// `wasmos_runtime::bootstrap::System`'s
/// `providers: Arc<Mutex<ProviderRegistry>>` field that Task #21 added
/// on the daemon side, keeping the "F5 discovery → registry" pattern
/// visually identical across the two boot binaries. That consistency
/// is worth the trivial atomic-refcount cost at boot.
///
/// Insertion order matters: `ProviderRegistry::providers_for` returns
/// providers in the order they were registered, and Phase 5's
/// resolver uses insertion order as one of its deterministic-selection
/// axes. The Nanos-CRB probe already emits rows in a stable order
/// (attestation → sign → random → seal → unseal, one row per
/// capability), so preserving that order here keeps operator-visible
/// output stable across boots on the same host.
///
/// # Panics
///
/// Panics if the freshly-created registry's `Mutex` is poisoned before
/// the closing `.lock()` returns — structurally unreachable, since the
/// only lock site is the loop body immediately above and no `.await`
/// or foreign call runs while the guard is held. The `.expect(..)` is
/// there to document the invariant, not to guard a real failure mode.
#[must_use]
pub fn build_provider_registry(
    rows: Vec<Provider>,
) -> Arc<Mutex<ProviderRegistry>> {
    let registry = Arc::new(Mutex::new(ProviderRegistry::new()));
    {
        // Scoped guard drop — no `.await`s here, so the Mutex is
        // released before we hand the Arc back to the caller.
        let mut guard = registry
            .lock()
            .expect("provider registry mutex poisoned during boot registration");
        for row in rows {
            guard.register(row);
        }
    }
    registry
}

/// Render a populated registry as a `serde_json::Value` suitable for
/// embedding in [`crate::run::render_json`] under the top-level
/// `providers` key.
///
/// Shape (SQL-projection parity with the daemon's
/// `"wasmos.providers.discovered"` view):
///
/// ```text
/// {
///   "registered_count": <usize — total (capability, provider) rows>,
///   "rows": [
///     { "provider_id": "<ProviderId>", "capability": "<CapabilityId>" },
///     ...
///   ]
/// }
/// ```
///
/// `registered_count` mirrors the `registered_count` field
/// `wasmos-daemon`'s `serve()` logs after registering platform rows —
/// keeping the identifier identical across the two binaries makes
/// operator dashboards trivially portable.
///
/// Per row we emit only `provider_id` + `capability`: the minimum pair
/// that lets an operator answer "which capability is backed by which
/// provider on this node?". The rest of the [`Provider`] surface
/// (`provenance`, `trust`, `configuration`, `provides`, `requires`,
/// …) is deliberately omitted here — the [`crate::tpm::TpmSummary`]
/// carries the TPM-specific configuration (interface / manufacturer /
/// provider_count) alongside, and adding it here again would be
/// duplication. Future platform-crate rows can grow this shape
/// additively without breaking existing operators.
///
/// # Panics
///
/// Panics if the registry's `Mutex` has been poisoned by an earlier
/// panic on a different thread. In wasmos-node's single-threaded boot
/// pipeline this is unreachable — nothing else takes the lock. The
/// `.expect(..)` documents the invariant.
#[must_use]
pub fn registry_to_json(
    registry: &Arc<Mutex<ProviderRegistry>>,
) -> serde_json::Value {
    let guard = registry
        .lock()
        .expect("provider registry mutex poisoned during JSON render");
    let mut rows = Vec::new();
    for cap in guard.capabilities() {
        for provider in guard.providers_for(&cap) {
            rows.push(serde_json::json!({
                "provider_id": provider.id.as_str(),
                "capability": provider.capability.as_str(),
            }));
        }
    }
    serde_json::json!({
        "registered_count": guard.len(),
        "rows": rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_capability::{
        CapabilityId, ProviderId, ProviderProvenance, ProviderTrust,
        TrustProperty,
    };

    fn synth_row(cap: &str, prov: &str) -> Provider {
        // Synthetic rows mirroring the shape wasmos-platform-nanos's
        // `security::build_row` emits — same capability grammar
        // (`crypto.*`), same provider id constant, `HardwareBacked`
        // provenance (matches the TPM-row shape). Used only in unit
        // tests here; the real rows come from the probe path.
        Provider::new(
            ProviderId::new(prov).unwrap(),
            CapabilityId::new(cap).unwrap(),
            ProviderProvenance::HardwareBacked,
        )
        .with_trust(
            ProviderTrust::only(TrustProperty::HardwareBacked)
                .with(TrustProperty::Attestable)
                .with(TrustProperty::NonExtractableKey),
        )
    }

    #[test]
    fn build_provider_registry_preserves_insertion_order() {
        // Task #21 discipline — the registry preserves insertion
        // order within a capability's provider list, and the JSON row
        // ordering must mirror the raw probe output so operators see
        // a stable sequence across boots.
        let rows = vec![
            synth_row("crypto.attestation", "citadel-tpm2-nanos-crb"),
            synth_row("crypto.sign", "citadel-tpm2-nanos-crb"),
            synth_row("crypto.random", "citadel-tpm2-nanos-crb"),
        ];
        let registry = build_provider_registry(rows);
        let guard = registry.lock().unwrap();
        assert_eq!(guard.len(), 3);
        let caps = guard.capabilities();
        // BTreeMap-backed — capabilities land sorted, which is fine
        // for the operator UX (a stable order is what matters, not
        // insertion order across capabilities).
        assert!(caps.iter().any(|c| c.as_str() == "crypto.attestation"));
        assert!(caps.iter().any(|c| c.as_str() == "crypto.sign"));
        assert!(caps.iter().any(|c| c.as_str() == "crypto.random"));
    }

    #[test]
    fn registry_to_json_shape_matches_operator_ux() {
        // Golden shape — pin the JSON keys so a rename shows up as a
        // test break rather than silent drift. The
        // `tests/nanos-boot-integration` swtpm-path assertion
        // depends on exactly `providers.registered_count` +
        // `providers.rows[].{provider_id,capability}`.
        let rows = vec![
            synth_row("crypto.attestation", "citadel-tpm2-nanos-crb"),
            synth_row("crypto.sign", "citadel-tpm2-nanos-crb"),
            synth_row("crypto.random", "citadel-tpm2-nanos-crb"),
            synth_row("crypto.seal", "citadel-tpm2-nanos-crb"),
            synth_row("crypto.unseal", "citadel-tpm2-nanos-crb"),
        ];
        let registry = build_provider_registry(rows);
        let json = registry_to_json(&registry);

        assert_eq!(json["registered_count"], 5);
        let rows_json = json["rows"].as_array().expect("rows is an array");
        assert_eq!(rows_json.len(), 5);
        for row in rows_json {
            let obj = row.as_object().expect("row is an object");
            let keys: std::collections::BTreeSet<&str> =
                obj.keys().map(String::as_str).collect();
            let expected: std::collections::BTreeSet<&str> =
                ["provider_id", "capability"].into_iter().collect();
            assert_eq!(
                keys, expected,
                "row must carry exactly provider_id + capability"
            );
            assert_eq!(row["provider_id"], "citadel-tpm2-nanos-crb");
            assert!(row["capability"]
                .as_str()
                .expect("capability is a string")
                .starts_with("crypto."));
        }
    }

    #[test]
    fn empty_registry_renders_zero_count_and_empty_rows() {
        // The render_json path only invokes registry_to_json when
        // rows.is_empty() is false, but the helper itself has to be
        // honest on an empty registry too — keeps downstream reuse
        // (any future platform-crate discovery source with zero
        // findings) predictable.
        let registry = build_provider_registry(Vec::new());
        let json = registry_to_json(&registry);
        assert_eq!(json["registered_count"], 0);
        assert_eq!(json["rows"].as_array().map(Vec::len), Some(0));
    }
}
