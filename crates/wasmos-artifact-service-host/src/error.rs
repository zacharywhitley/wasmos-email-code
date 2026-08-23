//! `std::io::Error` → WIT `artifact-error` conversion.
//!
//! Kept in one place so the two shipped backends and any downstream
//! embedder-authored backend produce the same failure taxonomy.

use crate::ArtifactError;

/// Map an I/O error into the WIT `artifact-error` variant. `NotFound`
/// maps to the eponymous WIT arm; every other io kind maps to
/// `Io(<message>)` so callers see the transport-level string.
pub fn to_artifact_error(err: std::io::Error) -> ArtifactError {
    match err.kind() {
        std::io::ErrorKind::NotFound => ArtifactError::NotFound,
        _ => ArtifactError::Io(err.to_string()),
    }
}
