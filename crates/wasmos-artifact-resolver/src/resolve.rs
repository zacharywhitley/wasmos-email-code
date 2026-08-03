//! The resolver itself.

use std::collections::HashMap;

use wasmos_artifact_cache::{ArtifactSource, Digest};
use wasmos_manifest_codec::{walk_digests, DeploymentManifest};

use crate::error::ResolveError;

/// Every digest a manifest references, mapped to its bytes.
///
/// Keyed by wire-form digest (`"blake3:..."` / `"sha256:..."`)
/// exactly as the manifest wrote it. Two `component-ref` entries
/// sharing a digest resolve once (per `walk_digests`'s dedup) and
/// share the same `Vec<u8>` value.
pub type ResolvedArtifacts = HashMap<String, Vec<u8>>;

/// Walk `manifest`'s digest closure, fetching each through
/// `source`. On the first failure, returns immediately with the
/// digest that failed and the underlying error.
///
/// # Errors
///
/// - [`ResolveError::InvalidDigest`] when a manifest digest can
///   not be parsed. The manifest was accepted upstream by
///   `wasmos-manifest-codec::parse` but the parser does not
///   validate digest form; that check happens here on first use.
/// - [`ResolveError::FetchFailed`] when `source.fetch` returns
///   any [`wasmos_artifact_cache::FetchError`] variant.
pub fn resolve_manifest(
    manifest: &DeploymentManifest,
    source: &dyn ArtifactSource,
) -> Result<ResolvedArtifacts, ResolveError> {
    let digests = walk_digests(manifest);
    let mut resolved = HashMap::with_capacity(digests.len());

    for digest_str in digests {
        let digest = Digest::parse(&digest_str).map_err(|source| {
            ResolveError::InvalidDigest {
                digest: digest_str.clone(),
                source,
            }
        })?;
        let bytes = source
            .fetch(&digest)
            .map_err(|source| ResolveError::FetchFailed {
                digest: digest_str.clone(),
                source,
            })?;
        resolved.insert(digest_str, bytes);
    }

    Ok(resolved)
}
