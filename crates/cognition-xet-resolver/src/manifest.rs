//! `ManifestReader` — multi-file model support layered on top
//! of any [`cognition_llm::Resolver`].
//!
//! # Why this isn't a `Resolver`
//!
//! [`cognition_llm::Resolver::resolve`] returns a single
//! `Vec<u8>` — matches the engine's [`cognition_llm::LlmEngine::load`]
//! signature, which is intentionally single-blob (§10, Phase 0
//! contract). A multi-file model layout (GGUF + tokenizer JSON,
//! ORT graph + weights, ExecuTorch .pte + companion files) needs
//! N fetches, not one — so it doesn't fit the `Resolver` seam
//! directly.
//!
//! Rather than break the single-blob contract, this helper sits
//! *above* any resolver:
//!
//! 1. Ask the base resolver for the manifest blob (whose TRI's
//!    digest points at the manifest bytes).
//! 2. Parse it as a [`cognition_manifest::Manifest`].
//! 3. Expose each [`cognition_manifest::ArtifactRecord`] and let
//!    the caller fetch its bytes via the same base resolver,
//!    keyed by the artifact's content digest.
//!
//! # Composition
//!
//! Works with any `Resolver`. Two common shapes:
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use cognition_llm::{FallbackResolver, MapResolver};
//! # use cognition_xet_resolver::{XetStoreResolver, ManifestReader};
//! # let cache = std::path::PathBuf::new();
//! // Local-only (Xet cache):
//! let xet = Arc::new(XetStoreResolver::open(cache).unwrap());
//! let reader = ManifestReader::open(xet, "tg:model/qwen/qwen3-4b@sha256:...").unwrap();
//! ```
//!
//! Add remote fallback via the standard `FallbackResolver` chain
//! (Xet local → HTTP mirror) and the reader picks up the
//! composed behavior for free.
//!
//! # Manifest bytes format
//!
//! [`ManifestReader::open`] auto-detects CBOR (§ authoritative
//! on-disk form) vs. JSON. YAML detection is out of scope — if a
//! caller ships YAML manifests, parse externally and use
//! [`ManifestReader::from_manifest`].

use std::sync::Arc;

use cognition_llm::{EngineError, ModelRef, Resolver};
use cognition_manifest::{ArtifactRecord, Manifest, ManifestError};

/// Read-only view of a Cognition manifest, backed by any
/// `Resolver` for artifact-byte fetches.
pub struct ManifestReader {
    base: Arc<dyn Resolver>,
    manifest: Manifest,
    /// The TRI the manifest was fetched by — kept for
    /// diagnostics only; not used for lookups.
    manifest_tri: String,
}

impl std::fmt::Debug for ManifestReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManifestReader")
            .field("manifest_tri", &self.manifest_tri)
            .field("artifact_count", &self.manifest.artifacts.len())
            .field("base_resolver_id", &self.base.id())
            .finish()
    }
}

impl ManifestReader {
    /// Fetch the manifest bytes via `base.resolve(...)`, parse
    /// them (CBOR then JSON, in that order), and hold the reader
    /// ready to serve per-artifact bytes on demand.
    ///
    /// YAML is intentionally NOT auto-detected — YAML and JSON
    /// share enough surface (a plain scalar is valid YAML but
    /// invalid JSON, a YAML tag can look like nothing else, and
    /// error messages get confusing) that guessing between them
    /// hides bugs. Callers who ship YAML manifests should use
    /// [`Self::open_with_format`] with [`ManifestFormat::Yaml`].
    pub fn open(
        base: Arc<dyn Resolver>,
        manifest_tri: impl Into<String>,
    ) -> Result<Self, ManifestReaderError> {
        Self::open_with_format(base, manifest_tri, ManifestFormat::CborOrJson)
    }

    /// Like [`Self::open`] but takes an explicit format hint.
    /// Use this when the manifest's on-wire format is known and
    /// you want to skip the auto-detect (or when it's YAML,
    /// which the auto-detect never attempts).
    pub fn open_with_format(
        base: Arc<dyn Resolver>,
        manifest_tri: impl Into<String>,
        format: ManifestFormat,
    ) -> Result<Self, ManifestReaderError> {
        let manifest_tri = manifest_tri.into();
        let bytes = base
            .resolve(&ModelRef { tri: manifest_tri.clone() })
            .map_err(ManifestReaderError::Fetch)?;
        let manifest = parse_manifest_with(&bytes, format)?;
        Ok(Self {
            base,
            manifest,
            manifest_tri,
        })
    }

    /// Wrap an already-parsed [`Manifest`] with a base resolver
    /// for the per-artifact fetch path. Useful when the caller
    /// obtained the manifest through an out-of-band channel
    /// (YAML config file, HTTP API returning JSON, tests).
    pub fn from_manifest(
        base: Arc<dyn Resolver>,
        manifest: Manifest,
        manifest_tri: impl Into<String>,
    ) -> Self {
        Self {
            base,
            manifest,
            manifest_tri: manifest_tri.into(),
        }
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn manifest_tri(&self) -> &str {
        &self.manifest_tri
    }

    pub fn artifacts(&self) -> &[ArtifactRecord] {
        &self.manifest.artifacts
    }

    /// Fetch the `idx`-th artifact's bytes via the base
    /// resolver. Returns [`ManifestReaderError::IndexOutOfBounds`]
    /// if `idx` is past `artifacts().len()`.
    pub fn read_artifact(&self, idx: usize) -> Result<Vec<u8>, ManifestReaderError> {
        let record = self.manifest.artifacts.get(idx).ok_or(
            ManifestReaderError::IndexOutOfBounds {
                idx,
                len: self.manifest.artifacts.len(),
            },
        )?;
        self.read_record(record)
    }

    /// Fetch an artifact's bytes given the record itself.
    /// Bridges the base resolver to the artifact's content
    /// digest via a synthesized per-artifact TRI.
    ///
    /// TRI-synthesis strategy: if the record carries its own
    /// [`ResourceId`] (`record.id`), it's used verbatim (via
    /// `Display`). Otherwise we synthesize
    /// `tg:artifact/anon@<algo>:<hex>` — enough for any digest-
    /// keyed resolver (Xet, HTTP by-digest) to hit.
    pub fn read_record(&self, record: &ArtifactRecord) -> Result<Vec<u8>, ManifestReaderError> {
        let tri = artifact_tri(record);
        self.base
            .resolve(&ModelRef { tri })
            .map_err(ManifestReaderError::Fetch)
    }

    /// Find the first artifact whose `runtime` matches, with
    /// optional precision and target filters. Returns the
    /// artifact + its index so a caller who prefers the index-
    /// based API can chain into [`Self::read_artifact`].
    pub fn find_artifact(
        &self,
        runtime: &str,
        precision: Option<&str>,
        target: Option<&str>,
    ) -> Option<(usize, &ArtifactRecord)> {
        self.manifest.artifacts.iter().enumerate().find(|(_, a)| {
            a.runtime == runtime
                && precision.is_none_or(|p| {
                    a.precision.as_deref() == Some(p)
                })
                && target.is_none_or(|t| a.targets.iter().any(|x| x == t))
        })
    }
}

/// Errors specific to the manifest reader path.
#[derive(Debug, thiserror::Error)]
pub enum ManifestReaderError {
    /// The base resolver failed to fetch (either the manifest
    /// itself or a per-artifact blob). Carries the underlying
    /// [`EngineError`] verbatim.
    #[error("resolver fetch failed: {0}")]
    Fetch(#[source] EngineError),
    /// The manifest bytes couldn't be parsed as either CBOR or
    /// JSON. Both parser errors are kept so a caller can
    /// diagnose which form was expected.
    #[error("failed to parse manifest bytes: cbor={cbor}; json={json}")]
    Parse { cbor: String, json: String },
    /// [`ManifestReader::read_artifact`] called with an index
    /// past the artifact list length.
    #[error("artifact index {idx} out of bounds (len={len})")]
    IndexOutOfBounds { idx: usize, len: usize },
    /// Bubbling any other manifest-format failure (currently
    /// only used to keep the enum extensible without a break).
    #[error("manifest error: {0}")]
    Format(#[source] ManifestError),
}

/// Which manifest wire-format to expect when parsing bytes.
///
/// Auto-detect is CBOR-first with a JSON fallback gated on the
/// bytes looking text-shaped; YAML never enters auto-detect
/// because YAML and JSON share enough surface that guessing
/// hides bugs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestFormat {
    /// Auto-detect: try CBOR, then JSON if bytes look text-y.
    /// Default for [`ManifestReader::open`].
    CborOrJson,
    /// Explicit CBOR only.
    Cbor,
    /// Explicit JSON only.
    Json,
    /// Explicit YAML only. Not part of auto-detect — callers
    /// who ship YAML manifests must opt in.
    Yaml,
}

/// Parse manifest bytes under the given [`ManifestFormat`].
/// Extracted from `parse_manifest` so the YAML branch can be
/// added without touching the auto-detect logic.
fn parse_manifest_with(
    bytes: &[u8],
    format: ManifestFormat,
) -> Result<Manifest, ManifestReaderError> {
    match format {
        ManifestFormat::CborOrJson => parse_manifest_auto(bytes),
        ManifestFormat::Cbor => Manifest::from_cbor(bytes).map_err(|e| {
            ManifestReaderError::Parse {
                cbor: e.to_string(),
                json: "not attempted (format=Cbor)".into(),
            }
        }),
        ManifestFormat::Json => {
            let text = std::str::from_utf8(bytes)
                .map_err(|utf8| ManifestReaderError::Parse {
                    cbor: "not attempted (format=Json)".into(),
                    json: format!("bytes are not valid UTF-8: {utf8}"),
                })?;
            Manifest::from_json(text).map_err(|json_err| ManifestReaderError::Parse {
                cbor: "not attempted (format=Json)".into(),
                json: json_err.to_string(),
            })
        }
        ManifestFormat::Yaml => {
            let text = std::str::from_utf8(bytes).map_err(|utf8| {
                ManifestReaderError::Parse {
                    cbor: "not attempted (format=Yaml)".into(),
                    json: format!("yaml requires valid UTF-8; got {utf8}"),
                }
            })?;
            Manifest::from_yaml(text).map_err(ManifestReaderError::Format)
        }
    }
}

/// Best-effort parse: try CBOR (the on-disk authoritative
/// form) first, then JSON. YAML is intentionally not attempted
/// — it needs an explicit caller decision via
/// [`ManifestFormat::Yaml`].
fn parse_manifest_auto(bytes: &[u8]) -> Result<Manifest, ManifestReaderError> {
    match Manifest::from_cbor(bytes) {
        Ok(m) => Ok(m),
        Err(cbor_err) => {
            let cbor_msg = cbor_err.to_string();
            // Only try JSON if the bytes plausibly *are* text —
            // CBOR bytes may start with any byte, so a
            // whitespace-or-brace heuristic keeps the second
            // parse from wasting cycles on obvious binaries.
            let looks_like_json = bytes
                .iter()
                .find(|b| !b.is_ascii_whitespace())
                .is_some_and(|b| *b == b'{' || *b == b'[');
            if looks_like_json {
                let text = std::str::from_utf8(bytes)
                    .map_err(|utf8| ManifestReaderError::Parse {
                        cbor: cbor_msg.clone(),
                        json: format!("bytes are not valid UTF-8: {utf8}"),
                    })?;
                Manifest::from_json(text).map_err(|json_err| ManifestReaderError::Parse {
                    cbor: cbor_msg,
                    json: json_err.to_string(),
                })
            } else {
                Err(ManifestReaderError::Parse {
                    cbor: cbor_msg,
                    json: "bytes do not look like JSON; not attempted".into(),
                })
            }
        }
    }
}

fn artifact_tri(record: &ArtifactRecord) -> String {
    if let Some(id) = &record.id {
        return id.to_string();
    }
    format!("tg:artifact/anon@{}", record.content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_llm::MapResolver;
    use cognition_manifest::{HfSource, ModelHeader, SourceRef};
    use cognition_model::Digest;

    fn mk_record(runtime: &str, bytes: &[u8]) -> (ArtifactRecord, Digest, Vec<u8>) {
        let payload = bytes.to_vec();
        let digest = Digest::sha256_of(&payload);
        let record = ArtifactRecord {
            runtime: runtime.into(),
            precision: None,
            targets: Vec::new(),
            content: digest.clone(),
            size: payload.len() as u64,
            source: SourceRef::Huggingface(HfSource {
                repository: "test/repo".into(),
                revision: "0000000000000000000000000000000000000000".into(),
                path: "model.gguf".into(),
                repo_type: Default::default(),
            }),
            xet: None,
            id: None,
            visibility: Default::default(),
            certifications: Vec::new(),
        };
        (record, digest, payload)
    }

    fn build_manifest(records: Vec<ArtifactRecord>) -> Manifest {
        Manifest::new(
            ModelHeader {
                namespace: "test".into(),
                name: "multi".into(),
                revision: Some("v1".into()),
                id: None,
            },
            records,
        )
    }

    fn seed_map_resolver(manifest_tri: &str, manifest: &Manifest, records: &[(Digest, Vec<u8>)]) -> MapResolver {
        let mut r = MapResolver::new();
        let manifest_bytes = manifest.to_cbor().unwrap();
        r.insert(manifest_tri.to_string(), manifest_bytes);
        for (digest, bytes) in records {
            let synth = format!("tg:artifact/anon@{}", digest);
            r.insert(synth, bytes.clone());
        }
        r
    }

    #[test]
    fn opens_manifest_from_cbor_and_lists_artifacts() {
        let (rec_a, dig_a, bytes_a) = mk_record("gguf", b"weights payload A");
        let (rec_b, dig_b, bytes_b) = mk_record("gguf", b"weights payload B");
        let manifest = build_manifest(vec![rec_a, rec_b]);
        let manifest_bytes = manifest.to_cbor().unwrap();
        let manifest_digest = Digest::sha256_of(&manifest_bytes);
        let manifest_tri = format!("tg:model/test/multi@{}", manifest_digest);

        let base = seed_map_resolver(
            &manifest_tri,
            &manifest,
            &[(dig_a.clone(), bytes_a.clone()), (dig_b.clone(), bytes_b.clone())],
        );

        let reader = ManifestReader::open(Arc::new(base), &manifest_tri).unwrap();
        assert_eq!(reader.artifacts().len(), 2);
        assert_eq!(reader.artifacts()[0].content, dig_a);
        assert_eq!(reader.artifacts()[1].content, dig_b);
    }

    #[test]
    fn opens_manifest_from_json() {
        let (rec, dig, payload) = mk_record("gguf", b"json-carried payload");
        let manifest = build_manifest(vec![rec]);
        let manifest_bytes = manifest.to_json().unwrap().into_bytes();
        let manifest_digest = Digest::sha256_of(&manifest_bytes);
        let manifest_tri = format!("tg:model/test/multi@{}", manifest_digest);

        let mut base = MapResolver::new();
        base.insert(manifest_tri.clone(), manifest_bytes);
        base.insert(format!("tg:artifact/anon@{}", dig), payload.clone());

        let reader = ManifestReader::open(Arc::new(base), &manifest_tri).unwrap();
        let out = reader.read_artifact(0).unwrap();
        assert_eq!(out, payload);
    }

    #[test]
    fn reads_each_artifact_via_base_resolver() {
        let (rec_a, dig_a, bytes_a) = mk_record("gguf", b"AAA");
        let (rec_b, dig_b, bytes_b) = mk_record("gguf", b"BBBBB");
        let manifest = build_manifest(vec![rec_a, rec_b]);
        let manifest_bytes = manifest.to_cbor().unwrap();
        let manifest_digest = Digest::sha256_of(&manifest_bytes);
        let manifest_tri = format!("tg:model/test/multi@{}", manifest_digest);

        let base = seed_map_resolver(
            &manifest_tri,
            &manifest,
            &[(dig_a.clone(), bytes_a.clone()), (dig_b.clone(), bytes_b.clone())],
        );

        let reader = ManifestReader::open(Arc::new(base), &manifest_tri).unwrap();
        assert_eq!(reader.read_artifact(0).unwrap(), bytes_a);
        assert_eq!(reader.read_artifact(1).unwrap(), bytes_b);
    }

    #[test]
    fn read_artifact_index_out_of_bounds() {
        let (rec, _dig, _payload) = mk_record("gguf", b"only one");
        let manifest = build_manifest(vec![rec]);
        let manifest_bytes = manifest.to_cbor().unwrap();
        let manifest_digest = Digest::sha256_of(&manifest_bytes);
        let manifest_tri = format!("tg:model/test/multi@{}", manifest_digest);

        let mut base = MapResolver::new();
        base.insert(manifest_tri.clone(), manifest_bytes);
        let reader = ManifestReader::open(Arc::new(base), &manifest_tri).unwrap();
        let err = reader.read_artifact(1).unwrap_err();
        assert!(matches!(
            err,
            ManifestReaderError::IndexOutOfBounds { idx: 1, len: 1 }
        ));
    }

    #[test]
    fn base_resolver_miss_on_manifest_surfaces_as_fetch_error() {
        let base = MapResolver::new();
        let err = ManifestReader::open(
            Arc::new(base),
            "tg:model/test/nope@sha256:0000000000000000000000000000000000000000000000000000000000000000",
        )
        .unwrap_err();
        match err {
            ManifestReaderError::Fetch(EngineError::ArtifactNotFound(_)) => {}
            other => panic!("expected Fetch(ArtifactNotFound), got {other:?}"),
        }
    }

    #[test]
    fn base_resolver_miss_on_artifact_surfaces_as_fetch_error() {
        // Manifest resolves but its declared artifact does not.
        let (rec, _dig, _payload) = mk_record("gguf", b"never inserted");
        let manifest = build_manifest(vec![rec]);
        let manifest_bytes = manifest.to_cbor().unwrap();
        let manifest_digest = Digest::sha256_of(&manifest_bytes);
        let manifest_tri = format!("tg:model/test/multi@{}", manifest_digest);

        let mut base = MapResolver::new();
        base.insert(manifest_tri.clone(), manifest_bytes);
        // Deliberately do NOT insert the artifact blob.

        let reader = ManifestReader::open(Arc::new(base), &manifest_tri).unwrap();
        let err = reader.read_artifact(0).unwrap_err();
        assert!(matches!(
            err,
            ManifestReaderError::Fetch(EngineError::ArtifactNotFound(_))
        ));
    }

    #[test]
    fn find_artifact_matches_runtime_then_precision() {
        let mut rec_fp16 = mk_record("gguf", b"fp16 payload").0;
        rec_fp16.precision = Some("fp16".into());
        let mut rec_int8 = mk_record("gguf", b"int8 payload").0;
        rec_int8.precision = Some("int8".into());
        let rec_ort = mk_record("ort", b"ort payload").0;

        let manifest = build_manifest(vec![rec_fp16, rec_int8, rec_ort]);
        let manifest_bytes = manifest.to_cbor().unwrap();
        let manifest_digest = Digest::sha256_of(&manifest_bytes);
        let manifest_tri = format!("tg:model/test/multi@{}", manifest_digest);
        let mut base = MapResolver::new();
        base.insert(manifest_tri.clone(), manifest_bytes);
        let reader = ManifestReader::open(Arc::new(base), &manifest_tri).unwrap();

        let (idx, hit) = reader.find_artifact("gguf", Some("int8"), None).unwrap();
        assert_eq!(idx, 1);
        assert_eq!(hit.precision.as_deref(), Some("int8"));

        // No precision filter picks the first gguf.
        let (idx0, _) = reader.find_artifact("gguf", None, None).unwrap();
        assert_eq!(idx0, 0);

        // Missing runtime returns None.
        assert!(reader.find_artifact("wasm-vm", None, None).is_none());
    }

    #[test]
    fn parse_failure_reports_both_form_diagnostics() {
        // Bytes that are neither valid CBOR nor valid JSON.
        // Use a leading `{` so the JSON attempt is actually
        // exercised (proves both diagnostics land).
        let garbage = b"{not really json either".to_vec();
        let digest = Digest::sha256_of(&garbage);
        let tri = format!("tg:model/test/garbage@{}", digest);
        let mut base = MapResolver::new();
        base.insert(tri.clone(), garbage);
        let err = ManifestReader::open(Arc::new(base), &tri).unwrap_err();
        match err {
            ManifestReaderError::Parse { cbor, json } => {
                assert!(!cbor.is_empty());
                assert!(!json.is_empty());
                assert!(!json.contains("not attempted"), "leading '{{' must trigger JSON attempt");
            }
            other => panic!("expected Parse, got {other:?}"),
        }
    }

    #[test]
    fn parse_failure_skips_json_when_bytes_are_binary() {
        // Leading 0xff — clearly not JSON. Should skip the JSON
        // attempt and note that in the error.
        let garbage: Vec<u8> = vec![0xff, 0xfe, 0xfd, 0x00, 0x01];
        let digest = Digest::sha256_of(&garbage);
        let tri = format!("tg:model/test/binary@{}", digest);
        let mut base = MapResolver::new();
        base.insert(tri.clone(), garbage);
        let err = ManifestReader::open(Arc::new(base), &tri).unwrap_err();
        match err {
            ManifestReaderError::Parse { json, .. } => {
                assert!(json.contains("not attempted"));
            }
            other => panic!("expected Parse, got {other:?}"),
        }
    }

    #[test]
    fn opens_manifest_from_yaml_with_explicit_format() {
        let (rec, dig, payload) = mk_record("gguf", b"yaml-carried payload");
        let manifest = build_manifest(vec![rec]);
        let manifest_bytes = manifest.to_yaml().unwrap().into_bytes();
        let manifest_digest = Digest::sha256_of(&manifest_bytes);
        let manifest_tri = format!("tg:model/test/multi@{}", manifest_digest);

        let mut base = MapResolver::new();
        base.insert(manifest_tri.clone(), manifest_bytes);
        base.insert(format!("tg:artifact/anon@{}", dig), payload.clone());

        let reader =
            ManifestReader::open_with_format(Arc::new(base), &manifest_tri, ManifestFormat::Yaml)
                .unwrap();
        let out = reader.read_artifact(0).unwrap();
        assert_eq!(out, payload);
    }

    #[test]
    fn auto_detect_does_not_accept_yaml() {
        // A YAML-only manifest (no leading `{`/`[`) must NOT
        // silently succeed under the auto-detect path — that's
        // the whole point of gating YAML behind an explicit
        // format hint.
        let (rec, _dig, _payload) = mk_record("gguf", b"yaml payload");
        let manifest = build_manifest(vec![rec]);
        let manifest_bytes = manifest.to_yaml().unwrap().into_bytes();
        assert!(
            manifest_bytes[0] != b'{' && manifest_bytes[0] != b'[',
            "test invariant: YAML must not start with a JSON marker"
        );
        let manifest_digest = Digest::sha256_of(&manifest_bytes);
        let manifest_tri = format!("tg:model/test/multi@{}", manifest_digest);
        let mut base = MapResolver::new();
        base.insert(manifest_tri.clone(), manifest_bytes);
        let err = ManifestReader::open(Arc::new(base), &manifest_tri).unwrap_err();
        assert!(matches!(err, ManifestReaderError::Parse { .. }));
    }

    #[test]
    fn explicit_json_format_skips_cbor_attempt() {
        let (rec, dig, payload) = mk_record("gguf", b"json payload");
        let manifest = build_manifest(vec![rec]);
        let manifest_bytes = manifest.to_json().unwrap().into_bytes();
        let manifest_digest = Digest::sha256_of(&manifest_bytes);
        let manifest_tri = format!("tg:model/test/multi@{}", manifest_digest);
        let mut base = MapResolver::new();
        base.insert(manifest_tri.clone(), manifest_bytes);
        base.insert(format!("tg:artifact/anon@{}", dig), payload.clone());

        let reader = ManifestReader::open_with_format(
            Arc::new(base),
            &manifest_tri,
            ManifestFormat::Json,
        )
        .unwrap();
        assert_eq!(reader.read_artifact(0).unwrap(), payload);
    }

    #[test]
    fn from_manifest_bypasses_the_manifest_fetch() {
        // A caller who already has a Manifest in hand (loaded
        // from a YAML file, from a config API, from a test) can
        // still use the reader to fetch artifacts through the
        // Resolver seam.
        let (rec, dig, payload) = mk_record("gguf", b"pre-parsed");
        let manifest = build_manifest(vec![rec]);
        let mut base = MapResolver::new();
        base.insert(format!("tg:artifact/anon@{}", dig), payload.clone());

        let reader = ManifestReader::from_manifest(
            Arc::new(base),
            manifest,
            "tg:model/test/pre-parsed@sha256:0",
        );
        assert_eq!(reader.read_artifact(0).unwrap(), payload);
    }
}
