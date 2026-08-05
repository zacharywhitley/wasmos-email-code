//! Top-level boot entry — pulls config + fetcher + delivery-layer
//! pipeline together and hands back a JSON-shaped summary the bin
//! writes to the Nanos console.

use serde_json::json;
use wasmos_delivery_boot::{run_boot, BootSummary, HttpManifestFetcher, ManifestFetcher};

use crate::config::NodeConfig;
use crate::platform::{self, INTENDED_RUNTIME, INTENDED_RUNTIME_VERSION};
use crate::tpm::{probe_tpm, summary_to_json};

/// Drive the delivery-layer pipeline against `config` using `fetcher`.
///
/// # Errors
///
/// Any error from `wasmos_delivery_boot::run_boot`, returned as a short
/// human-readable string. The bin surfaces this on stderr and exits
/// with code 1.
pub fn boot_node(
    config: NodeConfig,
    fetcher: &dyn ManifestFetcher,
) -> Result<BootSummary, String> {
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
/// When the `nanos-tpm` feature is enabled a `tpm` field is included,
/// populated by [`probe_tpm`] — see [`crate::tpm::TpmSummary`] for the
/// shape. When the feature is off the field is omitted entirely so a
/// scaffold `cargo check` build produces the same JSON shape it always
/// has.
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
    if let Some(tpm) = probe_tpm() {
        // The `tpm` key lands only when the `nanos-tpm` feature is on.
        // Unwrap on as_object_mut is safe — the `json!({..})` literal
        // above is always a JSON object.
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
            (
                "WASMOS_CACHE_DIR",
                cache_dir.to_string_lossy().as_ref(),
            ),
            (
                "WASMOS_SNAPSHOT_DIR",
                snap_dir.to_string_lossy().as_ref(),
            ),
            (
                "WASMOS_TRUST_KID",
                format!("{kid}={hex_pub}").as_str(),
            ),
        ]);

        let cfg = NodeConfig::from_map(&vars).expect("env parse");
        let err = boot_node(cfg, &fetcher)
            .expect_err("resolve must fail — no live CAS in this test");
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
    #[cfg(not(feature = "nanos-tpm"))]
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
        let parsed: serde_json::Value =
            serde_json::from_str(&render_json(&summary)).unwrap();
        assert!(parsed.get("tpm").is_none());
    }

    #[test]
    #[cfg(feature = "nanos-tpm")]
    fn render_json_includes_absent_tpm_shape_on_non_nanos_hosts() {
        // Feature-on path — the JSON summary gains a `tpm` field. The
        // real syscall is unreachable on this host so the probe
        // returns an "absent" shape; the field must still exist so
        // Phase N5 e2e can distinguish "TPM probe ran + found
        // nothing" from "probe never ran".
        let summary = BootSummary {
            manifest_name: None,
            verified_kid: None,
            snapshot: "miss",
            digest_count: 0,
            total_bytes: 0,
        };
        let parsed: serde_json::Value =
            serde_json::from_str(&render_json(&summary)).unwrap();
        let tpm = parsed.get("tpm").expect("nanos-tpm feature must emit tpm field");
        assert_eq!(tpm["present"], false);
        assert_eq!(tpm["provider_count"], 0);
        assert_eq!(tpm["health"], "absent");
        // provider_id / interface / manufacturer are null on the
        // absent shape (JSON `null`, not missing keys).
        assert!(tpm["provider_id"].is_null());
        assert!(tpm["interface"].is_null());
        assert!(tpm["manufacturer"].is_null());
    }
}
