use thiserror::Error;

use wasmos_artifact_cache::FetchError;

#[derive(Debug, Error)]
pub enum ResolveError {
    /// The digest wire form in the manifest was malformed. Bubbles
    /// up from `Digest::parse` — surfaces here so callers see the
    /// failing digest rather than a bare parse error.
    #[error("manifest digest `{digest}` is malformed: {source}")]
    InvalidDigest {
        digest: String,
        #[source]
        source: FetchError,
    },

    /// An `ArtifactSource::fetch` call failed. Carries the digest
    /// that was requested so operators can trace which artifact
    /// the resolver got stuck on.
    #[error("failed to resolve `{digest}`: {source}")]
    FetchFailed {
        digest: String,
        #[source]
        source: FetchError,
    },
}
