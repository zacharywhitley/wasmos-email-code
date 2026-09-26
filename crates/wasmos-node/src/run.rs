//! Top-level boot entry — pulls config + fetcher + delivery-layer
//! pipeline together and hands back a JSON-shaped summary the bin
//! writes to the Nanos console.

use serde_json::json;
use wasmos_delivery_boot::{run_boot, BootSummary, HttpManifestFetcher, ManifestFetcher};

use crate::config::NodeConfig;
use crate::platform::{self, INTENDED_RUNTIME, INTENDED_RUNTIME_VERSION};
#[cfg(feature = "_tpm-any")]
use crate::providers::{build_provider_registry, registry_to_json};
#[cfg(feature = "_tpm-any")]
use crate::tpm::probe_tpm_rows_and_summary;
// `probe_tpm` is the summary-only entry point kept for backwards-compat
// callers that don't need the raw rows. With any TPM backend feature
// on, `render_json` uses the combined `probe_tpm_rows_and_summary`
// above (single probe → both halves), so `probe_tpm` is only reached
// on the feature-off path (where it unconditionally returns `None`,
// mirroring the pre-Task-#21 shape).
#[cfg(not(feature = "_tpm-any"))]
use crate::tpm::probe_tpm;
use crate::tpm::summary_to_json;

/// Drive the delivery-layer pipeline against `config` using `fetcher`.
///
/// # Errors
///
/// Any error from `wasmos_delivery_boot::run_boot`, returned as a short
/// human-readable string. The bin surfaces this on stderr and exits
/// with code 1.
pub fn boot_node(config: NodeConfig, fetcher: &dyn ManifestFetcher) -> Result<BootSummary, String> {
    // Confirm the Phase-11 seam even at scaffold — if this ever fails
    // to compile / link, the Nanos node has drifted from the accepted
    // RuntimeProvider architecture.
    let _provider = platform::nanos_runtime_provider();
    let bc = config.into_boot_config();
    run_boot(&bc, fetcher)
}

/// Convenience: reads `WASMOS_*` env vars, constructs the default
/// [`HttpManifestFetcher`], drives [`boot_node`], and returns the
/// summary formatted as JSON — the exact bytes the Nanos console
/// should see.
///
/// # Errors
///
/// Any error from config parse or the pipeline, as a short human
/// string.
pub fn boot_from_env() -> Result<String, String> {
    let config = NodeConfig::from_env().map_err(|e| e.to_string())?;
    let fetcher = HttpManifestFetcher::new();
    let summary = boot_node(config, &fetcher)?;
    Ok(render_json(&summary))
}

/// Render a boot summary as a single-line JSON object suitable for the
/// Nanos serial console. Includes the intended-runtime metadata so an
/// operator watching the console can confirm the engine selection
/// without shelling into the guest.
///
/// When any TPM backend feature is enabled (`nanos-tpm`,
/// `vtpm-software`, or `hwtpm-userspace`) a `tpm` field is
/// included, populated by [`probe_tpm_rows_and_summary`] — see
/// [`crate::tpm::TpmSummary`] for the shape. Additionally, when
/// the probe emits at least one provider row (i.e.
/// `tpm.present == true`), a `providers` field lands beside `tpm`
/// carrying the console-side equivalent of `SELECT provider_id,
/// capability FROM "wasmos.providers.discovered"` — see
/// [`crate::providers`] for the shape and Task #21's
/// `wasmos-daemon` sibling for the runtime-side SQL-projection
/// pattern this mirrors. When all TPM backend features are off,
/// both fields are omitted entirely so a scaffold `cargo check`
/// build produces the same JSON shape it always has.
///
/// The `providers` field is gated on `tpm.present == true` (not just
/// on the feature) — an "absent" probe returns zero rows, and emitting
/// an empty `providers: {registered_count:0, rows:[]}` block would be
/// noise for the operator, so the field is dropped in that case.
/// `tests/nanos-boot-integration/tests/boot_smoke.rs`'s no-TPM path
/// asserts this absence explicitly.
///
/// # Panics
///
/// Only if the root JSON value stops being an object after the
/// `json!({..})` literal above — a static-shape invariant, not
/// runtime-reachable.
#[must_use]
pub fn render_json(summary: &BootSummary) -> String {
    let mut value = json!({
        "phase": "N1",
        "adr": "0019",
        "manifest_name": summary.manifest_name,
        "verified_kid": summary.verified_kid,
        "snapshot": summary.snapshot,
        "digest_count": summary.digest_count,
        "total_bytes": summary.total_bytes,
        "runtime": {
            "intended": INTENDED_RUNTIME,
            "version": INTENDED_RUNTIME_VERSION,
        },
    });
    // Feature-on path — single probe hands back BOTH the raw rows AND
    // the condensed summary. The rows feed the local `ProviderRegistry`
    // (mirror of the daemon's F5 register_providers site added in
    // Task #21) that backs the `providers` JSON field; the summary
    // feeds the `tpm` field. Probing once (vs a `probe_tpm` +
    // `probe_tpm_rows_and_summary` pair) matters on real Nanos hosts
    // where each probe hits the CRB syscall wrappers.
    #[cfg(feature = "_tpm-any")]
    if let Some((rows, tpm)) = probe_tpm_rows_and_summary() {
        // Unwrap on as_object_mut is safe — the `json!({..})` literal
        // above is always a JSON object.
        let object = value
            .as_object_mut()
            .expect("render_json root is a JSON object");
        object.insert("tpm".to_string(), summary_to_json(&tpm));
        if !rows.is_empty() {
            // Rows-present branch — build the local registry and emit
            // the `providers` field. `rows.is_empty()` mirrors
            // `tpm.present == false`, so the two gates land in lockstep
            // and the no-TPM boot path stays free of an empty
            // `providers` block. See the `providers` module docstring
            // for the F5-parity rationale.
            let registry = build_provider_registry(rows);
            object.insert("providers".to_string(), registry_to_json(&registry));
        }
    }
    // Feature-off path — probe_tpm() (kept for backwards-compat callers
    // that only want the summary half) returns `None`, so neither field
    // lands. The scaffold `cargo check` build sees the same top-level
    // JSON shape as before this task.
    #[cfg(not(feature = "_tpm-any"))]
    if let Some(tpm) = probe_tpm() {
        value
            .as_object_mut()
            .expect("render_json root is a JSON object")
            .insert("tpm".to_string(), summary_to_json(&tpm));
    }
    value.to_string()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, HashMap};

    use ed25519_dalek::SigningKey;
    use wasmos_artifact_cache::Digest;
    use wasmos_delivery_boot::ManifestFetcher;
    use wasmos_manifest_codec::{parse, signature::sign, to_json_pretty};

    use super::*;
    use crate::config::NodeConfig;

    /// In-memory `ManifestFetcher` for tests — same shape as the one
    /// in `wasmos-delivery-boot`'s own tests, kept private here so
    /// this crate's mock-source resolve test stays self-contained.
    #[derive(Default)]
    struct MapFetcher {
        entries: RefCell<HashMap<String, Vec<u8>>>,
    }

    impl MapFetcher {
        fn put(&self, url: impl Into<String>, bytes: Vec<u8>) {
            self.entries.borrow_mut().insert(url.into(), bytes);
        }
    }

    impl ManifestFetcher for MapFetcher {
        fn fetch_manifest(&self, url: &str) -> Result<Vec<u8>, String> {
            self.entries
                .borrow()
                .get(url)
                .cloned()
                .ok_or_else(|| format!("no such url: {url}"))
        }
        fn fetch_signature(&self, url: &str) -> Result<Vec<u8>, String> {
            self.fetch_manifest(url)
        }
    }

    fn m(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    /// Config-parse + pipeline-shape smoke: verifies the env → pipeline
    /// wiring holds. Resolve fails against the non-live CAS (there is
    /// no server) but everything BEFORE resolve — manifest fetch,
    /// snapshot open, signature verify against a real trust root —
    /// exercises the exact code paths a Nanos boot would run.
    #[test]
    fn config_parse_and_signed_boot_reach_resolve() {
        // Signed manifest, real trust root, in-memory fetcher.
        let body = b"unit-body".to_vec();
        let digest = Digest::blake3_of(&body).to_string_form();
        let raw_manifest = format!(
            r#"{{
                "control-plane": {{ "digest": "{digest}" }},
                "controller":    {{ "digest": "{digest}" }},
                "target":        {{ "digest": "{digest}" }},
                "name":          "nanos-scaffold"
            }}"#
        )
        .into_bytes();
        let manifest = parse(&raw_manifest).unwrap();
        let canonical = to_json_pretty(&manifest).unwrap();

        let signing_key = SigningKey::from_bytes(&[13u8; 32]);
        let kid = "nanos-test-kid";
        let envelope = sign(&canonical, &signing_key, kid);
        let sig_bytes = serde_json::to_vec(&envelope).unwrap();

        let fetcher = MapFetcher::default();
        fetcher.put("http://ex.test/m.json", canonical);
        fetcher.put("http://ex.test/m.json.sig", sig_bytes);

        let hex_pub = hex::encode(signing_key.verifying_key().as_bytes());
        // Use per-test tmpdirs so a repeat run under the same target/
        // does not collide.
        let tmp = tempfile::tempdir().expect("tempdir");
        let cache_dir = tmp.path().join("cas");
        let snap_dir = tmp.path().join("snap");
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::create_dir_all(&snap_dir).unwrap();

        let vars = m(&[
            ("WASMOS_MANIFEST_URL", "http://ex.test/m.json"),
            ("WASMOS_CAS_ORIGIN", "http://ex.test/cas"),
            ("WASMOS_CACHE_DIR", cache_dir.to_string_lossy().as_ref()),
            ("WASMOS_SNAPSHOT_DIR", snap_dir.to_string_lossy().as_ref()),
            ("WASMOS_TRUST_KID", format!("{kid}={hex_pub}").as_str()),
        ]);

        let cfg = NodeConfig::from_map(&vars).expect("env parse");
        let err =
            boot_node(cfg, &fetcher).expect_err("resolve must fail — no live CAS in this test");
        // The failure is the resolve step (post-signature). Anything
        // earlier would mean a config-parse or verify regression.
        assert!(
            err.starts_with("resolve:"),
            "expected resolve error, got: {err}"
        );
    }

    #[test]
    fn render_json_includes_intended_runtime() {
        let summary = BootSummary {
            manifest_name: Some("hello".into()),
            verified_kid: Some("k1".into()),
            snapshot: "miss",
            digest_count: 3,
            total_bytes: 4096,
        };
        let rendered = render_json(&summary);
        let parsed: serde_json::Value = serde_json::from_str(&rendered).unwrap();
        assert_eq!(parsed["phase"], "N1");
        assert_eq!(parsed["adr"], "0019");
        assert_eq!(parsed["manifest_name"], "hello");
        assert_eq!(parsed["verified_kid"], "k1");
        assert_eq!(parsed["snapshot"], "miss");
        assert_eq!(parsed["digest_count"], 3);
        assert_eq!(parsed["total_bytes"], 4096);
        assert_eq!(parsed["runtime"]["intended"], INTENDED_RUNTIME);
        assert_eq!(parsed["runtime"]["version"], INTENDED_RUNTIME_VERSION);
    }

    #[test]
    #[cfg(not(feature = "_tpm-any"))]
    fn render_json_omits_tpm_field_when_feature_off() {
        // Scaffold path — no `wasmos-platform-nanos` dep pulled in,
        // and the JSON summary MUST NOT gain a `tpm` field. Downstream
        // tooling (Phase N5 e2e) uses the presence of the field as a
        // signal that the crate was built with Phase N3's probe wiring.
        let summary = BootSummary {
            manifest_name: None,
            verified_kid: None,
            snapshot: "miss",
            digest_count: 0,
            total_bytes: 0,
        };
        let parsed: serde_json::Value = serde_json::from_str(&render_json(&summary)).unwrap();
        assert!(parsed.get("tpm").is_none());
    }

    #[test]
    // Under any TPM backend feature: force absent-summary via
    // `WASMOS_TPM_PREFER=none` so the JSON includes the `tpm`
    // field with the absent shape regardless of which backends
    // are compiled in (see the sibling
    // `probe_returns_absent_summary_when_prefer_none`).
    #[cfg(feature = "_tpm-any")]
    fn render_json_includes_absent_tpm_shape_when_prefer_none() {
        // Feature-on path — the JSON summary gains a `tpm` field.
        // With `WASMOS_TPM_PREFER=none` no backend selects, so the
        // probe returns the absent shape and the field must still
        // exist (Phase N5 e2e distinguishes "TPM probe ran + found
        // nothing" from "probe never ran" by the field's presence).
        let _guard = crate::test_env::ENV_LOCK.lock().unwrap();
        std::env::set_var("WASMOS_TPM_PREFER", "none");
        let summary = BootSummary {
            manifest_name: None,
            verified_kid: None,
            snapshot: "miss",
            digest_count: 0,
            total_bytes: 0,
        };
        let rendered = render_json(&summary);
        std::env::remove_var("WASMOS_TPM_PREFER");
        let parsed: serde_json::Value = serde_json::from_str(&rendered).unwrap();
        let tpm = parsed
            .get("tpm")
            .expect("any TPM backend feature must emit tpm field");
        assert_eq!(tpm["present"], false);
        assert_eq!(tpm["provider_count"], 0);
        assert_eq!(tpm["health"], "absent");
        // provider_id / interface / manufacturer are null on the
        // absent shape (JSON `null`, not missing keys).
        assert!(tpm["provider_id"].is_null());
        assert!(tpm["interface"].is_null());
        assert!(tpm["manufacturer"].is_null());
    }

    #[test]
    #[cfg(not(feature = "_tpm-any"))]
    fn render_json_omits_providers_field_when_feature_off() {
        // Task #21 sibling — the `providers` field lands in lockstep
        // with `tpm`. Feature-off means neither field is emitted. The
        // scaffold `cargo check` build path relies on this to keep
        // the top-level JSON shape byte-identical to the pre-Task-#21
        // pre-Phase-N3 shape.
        let summary = BootSummary {
            manifest_name: None,
            verified_kid: None,
            snapshot: "miss",
            digest_count: 0,
            total_bytes: 0,
        };
        let parsed: serde_json::Value = serde_json::from_str(&render_json(&summary)).unwrap();
        assert!(parsed.get("providers").is_none());
    }

    #[test]
    // Under any TPM backend feature: `WASMOS_TPM_PREFER=none`
    // forces the probe to return an empty row set. The
    // `providers` field must NOT land in that case (emitting an
    // empty `providers: {registered_count:0, rows:[]}` would be
    // operator noise, and `tests/nanos-boot-integration` asserts
    // absence explicitly). The `tpm` field with `present: false`
    // still lands as the "probe ran + found nothing" signal.
    #[cfg(feature = "_tpm-any")]
    fn render_json_omits_providers_field_when_prefer_none() {
        let _guard = crate::test_env::ENV_LOCK.lock().unwrap();
        std::env::set_var("WASMOS_TPM_PREFER", "none");
        let summary = BootSummary {
            manifest_name: None,
            verified_kid: None,
            snapshot: "miss",
            digest_count: 0,
            total_bytes: 0,
        };
        let rendered = render_json(&summary);
        std::env::remove_var("WASMOS_TPM_PREFER");
        let parsed: serde_json::Value = serde_json::from_str(&rendered).unwrap();
        assert_eq!(parsed["tpm"]["present"], false);
        assert!(
            parsed.get("providers").is_none(),
            "providers field must be gated on tpm.present == true; \
             empty registry means no field (mirrors the no-TPM \
             boot-integration assertion)"
        );
    }
}
