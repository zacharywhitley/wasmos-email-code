//! `wasmos-delivery-boot` (library) — the provision-mode delivery-layer
//! pipeline extracted from the `wasmos-boot` CLI so downstream embedders
//! (Nanos, other unikernels, headless native hosts) can drive the same
//! sequence without reparsing arguments or re-implementing the summary
//! shape.
//!
//! Same steps as the CLI:
//!
//! 1. Fetch the manifest network-first (via a caller-supplied
//!    [`ManifestFetcher`]).
//! 2. Look up the snapshot store (if `snapshot_dir` given).
//! 3. On snapshot miss: fetch the signature envelope, verify against
//!    the trust root, walk digests, store snapshot.
//! 4. Resolve every digest through `Composed(FsCache, HttpSource)` —
//!    cache-first with HTTPS fallback.
//! 5. Populate a [`BootSummary`] the caller renders however it likes
//!    (the CLI turns it into text or JSON; the Nanos node emits JSON
//!    to stdout for the console).
//!
//! The CLI in `src/main.rs` is a thin wrapper: it parses argv into a
//! [`BootConfig`], drives [`run_boot`] with an HTTP-backed
//! [`ManifestFetcher`], and formats the result.
//!
//! ## Why a `ManifestFetcher` seam
//!
//! Two reasons:
//!
//! - Tests can pass a canned in-memory manifest without spinning a
//!   local HTTP server. `wasmos-node`'s config-parse +
//!   mock-source resolve test uses this to exercise the pipeline
//!   end-to-end.
//! - A future Nanos-side boot flow may fetch the manifest through a
//!   non-HTTPS channel (a preloaded block device, an
//!   attestation-provisioned bundle). Keeping fetch behind a trait
//!   avoids re-plumbing the whole pipeline when that lands.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use ed25519_dalek::VerifyingKey;
use wasmos_artifact_cache::{ArtifactSource, Composed, FsCache};
use wasmos_artifact_cache_http::HttpSource;
use wasmos_artifact_resolver::resolve_manifest;
use wasmos_manifest_codec::{
    parse, signature::verify as verify_signature, walk_digests, Envelope, TrustRoot,
};
use wasmos_snapshot_cache::{FsSnapshotStore, Snapshot, SnapshotKey, SnapshotStore};

/// Pipeline configuration. Identical shape to the CLI's `Cli` struct;
/// the CLI parser builds one of these and hands it to [`run_boot`].
#[derive(Debug, Clone)]
pub struct BootConfig {
    /// Absolute URL of the manifest JSON.
    pub manifest_url: String,
    /// CAS origin, e.g. `https://cas.example.com`. Digest fetches land
    /// at `${cas_origin}/<algo>/<hex>` per delivery-layer §8.2.
    pub cas_origin: String,
    /// Optional filesystem CAS cache root. `None` => memory-only.
    pub cache_dir: Option<PathBuf>,
    /// Optional snapshot-cache directory. `None` => no snapshot store.
    pub snapshot_dir: Option<PathBuf>,
    /// Ed25519 trust root as `(kid, raw_public_key_32_bytes)`.
    pub trust: Vec<(String, [u8; 32])>,
    /// Accept unsigned manifests (fails closed by default).
    pub allow_unsigned: bool,
    /// Override signature URL (default: `<manifest_url>.sig`).
    pub signature_url: Option<String>,
}

impl BootConfig {
    /// Minimal constructor for the two required fields. All other
    /// fields land on their default values.
    #[must_use]
    pub fn new(manifest_url: impl Into<String>, cas_origin: impl Into<String>) -> Self {
        Self {
            manifest_url: manifest_url.into(),
            cas_origin: cas_origin.into(),
            cache_dir: None,
            snapshot_dir: None,
            trust: Vec::new(),
            allow_unsigned: false,
            signature_url: None,
        }
    }
}

/// Result of a successful pipeline run.
///
/// The CLI renders this as human text or JSON; the Nanos node renders
/// it as JSON on stdout so the unikernel console shows structured boot
/// progress.
#[derive(Debug, Clone)]
pub struct BootSummary {
    /// Manifest's `name` field, if present.
    pub manifest_name: Option<String>,
    /// The `kid` whose key verified the signature. `None` if unsigned
    /// (only reachable with `allow_unsigned` set).
    pub verified_kid: Option<String>,
    /// One of `"hit"`, `"miss"`, `"disabled"`.
    pub snapshot: &'static str,
    /// Count of distinct digests walked.
    pub digest_count: usize,
    /// Sum of resolved artifact byte counts.
    pub total_bytes: usize,
}

/// Abstraction over how the manifest bytes and the signature envelope
/// are fetched. The CLI + Nanos node use the ureq-backed
/// [`HttpManifestFetcher`]; tests pass an in-memory implementation.
pub trait ManifestFetcher {
    /// Fetch the manifest JSON bytes at `url`.
    ///
    /// # Errors
    ///
    /// Any transport, HTTP-status, or read error is returned as a
    /// short human-readable string. The pipeline surfaces this as
    /// `"manifest fetch: <msg>"`.
    fn fetch_manifest(&self, url: &str) -> Result<Vec<u8>, String>;

    /// Fetch the signature envelope bytes at `url`.
    ///
    /// # Errors
    ///
    /// Same shape as [`Self::fetch_manifest`]. The pipeline may
    /// swallow the error when `allow_unsigned` is set.
    fn fetch_signature(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// Default `ManifestFetcher` — ureq-backed, 30-second timeout. Matches
/// the behaviour the CLI has shipped since D2. The Nanos node
/// constructs one of these against whatever HTTP endpoint the
/// operator configured.
pub struct HttpManifestFetcher {
    timeout: Duration,
}

impl HttpManifestFetcher {
    #[must_use]
    pub fn new() -> Self {
        Self {
            timeout: Duration::from_secs(30),
        }
    }

    #[must_use]
    pub fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }
}

impl Default for HttpManifestFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ManifestFetcher for HttpManifestFetcher {
    fn fetch_manifest(&self, url: &str) -> Result<Vec<u8>, String> {
        http_get(url, self.timeout)
    }

    fn fetch_signature(&self, url: &str) -> Result<Vec<u8>, String> {
        http_get(url, self.timeout)
    }
}

/// Drive the delivery-layer pipeline against `config`, using
/// `fetcher` for manifest + signature bytes.
///
/// # Errors
///
/// Returns a short human-readable message on:
///
/// - manifest fetch / parse failure
/// - snapshot-store open failure
/// - signature verify failure (when trust is configured)
/// - digest walk / resolve failure
pub fn run_boot(config: &BootConfig, fetcher: &dyn ManifestFetcher) -> Result<BootSummary, String> {
    // ---- 1. fetch manifest ---------------------------------------------
    let manifest_bytes = fetcher
        .fetch_manifest(&config.manifest_url)
        .map_err(|e| format!("manifest fetch: {e}"))?;
    let manifest = parse(&manifest_bytes).map_err(|e| format!("manifest parse: {e}"))?;

    // ---- 2. snapshot lookup --------------------------------------------
    let snapshot_store = config
        .snapshot_dir
        .as_ref()
        .map(|p| FsSnapshotStore::open(p).map_err(|e| format!("snapshot dir: {e}")))
        .transpose()?;
    let snapshot_key = SnapshotKey::from_manifest_bytes(&manifest_bytes);
    let cached = if let Some(store) = &snapshot_store {
        store
            .get(&snapshot_key)
            .map_err(|e| format!("snapshot get: {e}"))?
    } else {
        None
    };

    // ---- 3. signature verify (skip on snapshot hit) --------------------
    let (verified_kid, digests, snapshot_outcome): (Option<String>, Vec<String>, &'static str) =
        if let Some(cached_snapshot) = cached {
            (
                cached_snapshot.verified_kid,
                cached_snapshot.digest_closure,
                "hit",
            )
        } else {
            let trust_root =
                build_trust_root(&config.trust).map_err(|e| format!("trust root: {e}"))?;
            let verified = verify_or_policy(
                fetcher,
                &manifest_bytes,
                config.signature_url.as_deref(),
                &config.manifest_url,
                &trust_root,
                config.allow_unsigned,
            )?;
            let digests = walk_digests(&manifest);
            if let Some(store) = &snapshot_store {
                let mut snap = Snapshot::new(manifest_bytes.clone());
                snap.verified_kid.clone_from(&verified);
                snap.digest_closure.clone_from(&digests);
                store
                    .put(&snapshot_key, &snap)
                    .map_err(|e| format!("snapshot put: {e}"))?;
            }
            let outcome = if snapshot_store.is_some() {
                "miss"
            } else {
                "disabled"
            };
            (verified, digests, outcome)
        };

    // ---- 4. resolve digest closure -------------------------------------
    let source = build_source(config.cache_dir.as_ref(), &config.cas_origin)?;
    let resolved = resolve_manifest(&manifest, &*source).map_err(|e| format!("resolve: {e}"))?;
    let digest_count = digests.len().max(resolved.len());
    let total_bytes: usize = resolved.values().map(Vec::len).sum();

    Ok(BootSummary {
        manifest_name: manifest.name.clone(),
        verified_kid,
        snapshot: snapshot_outcome,
        digest_count,
        total_bytes,
    })
}

/// Build a `TrustRoot` from `(kid, raw_public_key_bytes)` pairs. Kept
/// public so the CLI + downstream binaries share the same construction
/// path (the CLI validates hex before calling this; downstream callers
/// that already hold raw bytes skip the hex round-trip).
///
/// # Errors
///
/// [`ed25519_dalek::SignatureError`] rendered as a human string when a
/// public-key byte string doesn't decode into an Ed25519 point.
pub fn build_trust_root(pairs: &[(String, [u8; 32])]) -> Result<TrustRoot, String> {
    let mut trust = TrustRoot::new();
    for (kid, key_bytes) in pairs {
        let key = VerifyingKey::from_bytes(key_bytes).map_err(|e| format!("kid `{kid}`: {e}"))?;
        trust.insert(kid.clone(), key);
    }
    Ok(trust)
}

fn verify_or_policy(
    fetcher: &dyn ManifestFetcher,
    manifest_bytes: &[u8],
    signature_url: Option<&str>,
    manifest_url: &str,
    trust: &TrustRoot,
    allow_unsigned: bool,
) -> Result<Option<String>, String> {
    if trust.is_empty() {
        if allow_unsigned {
            return Ok(None);
        }
        return Err(
            "signature required but no trust key was configured (or pass allow-unsigned)".into(),
        );
    }

    let sig_url = signature_url.map_or_else(|| format!("{manifest_url}.sig"), str::to_string);
    let sig_bytes = match fetcher.fetch_signature(&sig_url) {
        Ok(b) => b,
        Err(e) if allow_unsigned => {
            eprintln!(
                "wasmos-delivery-boot: warning: signature fetch failed ({e}); \
                 proceeding unsigned"
            );
            return Ok(None);
        }
        Err(e) => return Err(format!("signature fetch: {e}")),
    };

    let envelope: Envelope =
        serde_json::from_slice(&sig_bytes).map_err(|e| format!("signature envelope: {e}"))?;
    let kid = verify_signature(&envelope, manifest_bytes, trust)
        .map_err(|e| format!("signature verify: {e}"))?;
    Ok(Some(kid))
}

/// Build the `Composed(FsCache, HttpSource)` chain the resolver walks.
/// Public so downstream binaries with the same cache-first / network-
/// fallback shape can build the source without re-implementing the
/// composition.
///
/// # Errors
///
/// Returns the cache-directory open error as a short string.
pub fn build_source(
    cache_dir: Option<&PathBuf>,
    cas_origin: &str,
) -> Result<Box<dyn ArtifactSource>, String> {
    let http = HttpSource::new(cas_origin);
    if let Some(dir) = cache_dir {
        let fs = FsCache::open(dir).map_err(|e| format!("cache dir: {e}"))?;
        // Cache-first, HTTPS fallback. `.with_cache()` puts the FsCache
        // in populate-backwards position: a network hit writes the bytes
        // back into the fs cache so subsequent boots (and other digests
        // in the same run) find them locally without a network round
        // trip.
        let composed = Composed::new()
            .with_cache(Box::new(fs))
            .with_source(Box::new(http));
        Ok(Box::new(composed))
    } else {
        Ok(Box::new(http))
    }
}

fn http_get(url: &str, timeout: Duration) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new().timeout(timeout).build();
    let response = agent
        .get(url)
        .call()
        .map_err(|e| format!("GET {url}: {e}"))?;
    let mut body = Vec::new();
    response
        .into_reader()
        .read_to_end(&mut body)
        .map_err(|e| format!("read body from {url}: {e}"))?;
    Ok(body)
}

// ---------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use ed25519_dalek::SigningKey;
    use wasmos_artifact_cache::Digest;
    use wasmos_manifest_codec::{signature::sign, to_json_pretty, DeploymentManifest};

    use super::*;

    /// In-memory `ManifestFetcher` for tests. Keyed by URL.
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

    fn manifest_and_bytes() -> (DeploymentManifest, Vec<u8>) {
        let body = b"payload-a".to_vec();
        let digest = Digest::blake3_of(&body).to_string_form();
        let json = format!(
            r#"{{
                "control-plane": {{ "digest": "{digest}" }},
                "controller":    {{ "digest": "{digest}" }},
                "target":        {{ "digest": "{digest}" }},
                "name":          "unit-test-manifest"
            }}"#
        );
        let bytes = json.into_bytes();
        let manifest = parse(&bytes).expect("test manifest parses");
        // Re-serialise so signature covers the canonical form the
        // pipeline sees. `parse` doesn't care about whitespace but
        // signature verify is byte-exact.
        let canonical = to_json_pretty(&manifest).expect("re-serialise");
        (manifest, canonical)
    }

    #[test]
    fn boot_pipeline_runs_unsigned_end_to_end() {
        let (_, manifest_bytes) = manifest_and_bytes();
        // The single artifact the manifest references — served from an
        // in-memory HTTP source we plumb via BootConfig::cas_origin +
        // build_source. But here we don't build_source; instead we test
        // the pipeline shape directly by using `resolve_manifest`
        // through the actual composed source assembled from cas_origin.
        //
        // For a pure library test that doesn't want a live HTTP server,
        // we instead verify each seam individually — see the more
        // targeted tests below. The end-to-end mock-source resolve
        // lives in `crates/wasmos-node/src/main.rs`.
        let fetcher = MapFetcher::default();
        fetcher.put("http://example.test/manifest.json", manifest_bytes.clone());

        let config = BootConfig {
            manifest_url: "http://example.test/manifest.json".into(),
            cas_origin: "http://example.test/cas".into(),
            cache_dir: None,
            snapshot_dir: None,
            trust: Vec::new(),
            allow_unsigned: true,
            signature_url: None,
        };
        // We expect resolve to fail against a nonexistent HTTP CAS
        // (there's no server on example.test) but everything up to
        // resolve should have succeeded. Confirms the pre-resolve
        // seams — parse, snapshot, verify-or-policy — cooperate with
        // the ManifestFetcher trait.
        let err = run_boot(&config, &fetcher).expect_err("resolve should fail without live CAS");
        assert!(err.starts_with("resolve:"), "got: {err}");
    }

    #[test]
    fn signed_manifest_verifies_against_trust_root() {
        let (_, manifest_bytes) = manifest_and_bytes();
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let verifying_key = signing_key.verifying_key();
        let envelope = sign(&manifest_bytes, &signing_key, "test-kid");
        let sig_bytes = serde_json::to_vec(&envelope).unwrap();

        let fetcher = MapFetcher::default();
        fetcher.put("http://example.test/manifest.json", manifest_bytes);
        fetcher.put("http://example.test/manifest.json.sig", sig_bytes);

        let mut trust_bytes = [0u8; 32];
        trust_bytes.copy_from_slice(verifying_key.as_bytes());

        let config = BootConfig {
            manifest_url: "http://example.test/manifest.json".into(),
            cas_origin: "http://example.test/cas".into(),
            cache_dir: None,
            snapshot_dir: None,
            trust: vec![("test-kid".into(), trust_bytes)],
            allow_unsigned: false,
            signature_url: None,
        };
        // Again, resolve will fail — but signature verify must succeed
        // first, so the failure prefix pins us past the signature step.
        let err = run_boot(&config, &fetcher).expect_err("resolve should fail without live CAS");
        assert!(err.starts_with("resolve:"), "got: {err}");
    }

    #[test]
    fn missing_trust_and_no_allow_unsigned_is_rejected() {
        let (_, manifest_bytes) = manifest_and_bytes();
        let fetcher = MapFetcher::default();
        fetcher.put("http://example.test/manifest.json", manifest_bytes);

        let config = BootConfig::new(
            "http://example.test/manifest.json",
            "http://example.test/cas",
        );
        let err = run_boot(&config, &fetcher).expect_err("must reject");
        assert!(
            err.contains("signature required"),
            "expected signature-required policy error, got: {err}"
        );
    }
}
