//! Loader and runner error types.

use std::path::PathBuf;

use thiserror::Error;

/// Errors surfaced by [`crate::load_fixtures`] and helpers.
///
/// The runner itself never returns errors — a runtime that misbehaves
/// on a fixture ends up on [`crate::SuiteReport::failed`] with a
/// human-readable diff, not on a `Result::Err`. This enum is reserved
/// for problems the loader hits before the runner can start (missing
/// side-cars, malformed TOML, unreadable directories).
#[derive(Debug, Error)]
pub enum ConformanceError {
    /// Failed to read a fixture file from disk.
    #[error("io error reading {path}: {source}")]
    Io {
        /// The path the loader tried to open.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// A `<name>.fc` file had no matching `<name>.expected.toml`
    /// sibling.
    #[error("missing expected side-car for fixture {envelope}: looked for {expected}")]
    MissingExpectedSideCar {
        /// The envelope path (`.fc`).
        envelope: PathBuf,
        /// The path the loader looked for the sibling `.expected.toml`.
        expected: PathBuf,
    },

    /// Failed to parse a `<name>.expected.toml` sibling.
    #[error("failed to parse expected TOML at {path}: {source}")]
    ExpectedParse {
        /// The path to the malformed `.expected.toml`.
        path: PathBuf,
        /// The underlying TOML parse error.
        #[source]
        source: toml::de::Error,
    },

    /// A `<name>.expected.toml` file declared neither `[verification]`
    /// nor `[error]` at its top level. Every expected outcome must
    /// pick one branch.
    #[error(
        "expected TOML at {path} declared neither [verification] nor [error]; \
        pick one"
    )]
    ExpectedMissingOutcome {
        /// The offending path.
        path: PathBuf,
    },

    /// A `<name>.expected.toml` file declared both `[verification]`
    /// and `[error]` at its top level. Every expected outcome must
    /// pick exactly one branch.
    #[error(
        "expected TOML at {path} declared both [verification] and [error]; \
        pick one"
    )]
    ExpectedAmbiguousOutcome {
        /// The offending path.
        path: PathBuf,
    },

    /// Failed to parse a `<name>.trust-store.toml` side-car.
    #[error("failed to parse trust-store TOML at {path}: {source}")]
    TrustStoreParse {
        /// The path to the malformed trust-store side-car.
        path: PathBuf,
        /// The underlying TOML parse error.
        #[source]
        source: toml::de::Error,
    },

    /// A trust-store side-car referenced an unrecognised algorithm.
    #[error(
        "trust-store TOML at {path} declared unsupported algorithm {algorithm:?} \
        (expected one of EdDSA, ES256, ES384)"
    )]
    TrustStoreUnsupportedAlgorithm {
        /// The offending path.
        path: PathBuf,
        /// The rejected algorithm string.
        algorithm: String,
    },

    /// A hex-encoded public-key blob in a trust-store side-car failed
    /// to decode.
    #[error("trust-store TOML at {path} carried invalid hex for `key`: {source}")]
    TrustStoreHex {
        /// The offending path.
        path: PathBuf,
        /// The underlying hex-decode error.
        #[source]
        source: hex::FromHexError,
    },

    /// A hex-encoded public-key blob in a trust-store side-car had the
    /// wrong length for the declared algorithm.
    #[error(
        "trust-store TOML at {path} declared algorithm {algorithm} but `key` was \
        {actual} bytes (expected {expected})"
    )]
    TrustStoreKeyLen {
        /// The offending path.
        path: PathBuf,
        /// The declared algorithm token.
        algorithm: String,
        /// Observed key length in bytes.
        actual: usize,
        /// Required key length in bytes.
        expected: usize,
    },
}
