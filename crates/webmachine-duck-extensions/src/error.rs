// SPDX-License-Identifier: BSD-2-Clause
//
//! Loader error taxonomy.
//!
//! The variants below mirror 1:1 the `loader-error` enum described in
//! `scratchpad/phase4-ducklink-design.json` / `option_b.wit_interface_shape`,
//! so Phase 2 can wire a `From<LoaderError> for wit::LoaderError` translation
//! without inventing new names. Each variant carries the diagnostic payload
//! the WIT boundary is going to want in its error text — Phase 2's WIT enum
//! flattens the payload back out because component-model `enum`s cannot carry
//! data, but the WIT `error` interface can still surface the string via a
//! `describe(err: loader-error) -> string` helper. Keeping the payload here
//! means we do not lose that detail on the way through.

use thiserror::Error;

/// Error surface for the loader. Matches the Phase 2 WIT `loader-error` enum
/// variants shape-for-shape (name + kind); the string payloads travel across
/// the WIT boundary through a sibling `describe` helper.
#[derive(Debug, Error)]
pub enum LoaderError {
    /// The `LOAD <name>` statement asked for an extension whose name is not
    /// in the catalog. Maps to WIT `unknown-extension`.
    #[error("unknown extension: '{name}' not in catalog")]
    UnknownExtension { name: String },

    /// The catalog resolved the name to a digest, but the caller's
    /// [`crate::ContentStore`] does not have the blob. Maps to WIT
    /// `blob-not-cached`. Common cause: the extension .wasm has not been
    /// admitted into the artifact cache yet.
    #[error("blob not cached: digest {digest} for extension '{name}'")]
    BlobNotCached { name: String, digest: String },

    /// The blob is available but did not compile / link as a wasm component.
    /// Maps to WIT `instantiate-failed`. The wrapped `String` is the
    /// wasmtime error text, useful for operator-facing diagnostics but not
    /// intended to be parsed.
    #[error("instantiate failed for extension '{name}': {reason}")]
    InstantiateFailed { name: String, reason: String },

    /// The component compiled but its imported `duckdb:extension` package
    /// version does not match what the host speaks. Maps to WIT
    /// `contract-mismatch`. Wraps the actionable message from
    /// [`crate::contract::check_component_version`].
    #[error("contract mismatch for extension '{name}': {reason}")]
    ContractMismatch { name: String, reason: String },

    /// The extension's callback trapped or the guest exited during
    /// dispatch. Maps to WIT `callback-trapped`. Phase 2's host impl
    /// synthesizes this when a resource-bound `dispatch(callback-name,
    /// args)` errors out of the guest.
    #[error("callback trapped for extension '{name}' callback '{callback}': {reason}")]
    CallbackTrapped {
        name: String,
        callback: String,
        reason: String,
    },

    /// Host policy refused the load: extensions_dir empty, allowlist
    /// mismatch, per-cell quota exceeded. Maps to WIT `policy-denied`.
    #[error("policy denied loading extension '{name}': {reason}")]
    PolicyDenied { name: String, reason: String },

    /// Catalog file could not be parsed / opened. Not in the WIT enum —
    /// the catalog is host-side, so this stays in-crate and is not
    /// exposed to the guest.
    #[error("catalog error: {0}")]
    Catalog(String),
}

/// Errors from the caller-supplied [`crate::ContentStore`].
///
/// A separate typed error keeps `ContentStore` implementations from having
/// to depend on `webmachine-duck-extensions` for anything other than this
/// enum — `LoaderError::BlobNotCached` is synthesized from `StoreError`
/// inside `ExtensionRegistry::resolve`.
#[derive(Debug, Error)]
pub enum StoreError {
    /// Digest is well-formed but no entry exists.
    #[error("blob not found: {digest}")]
    NotFound { digest: String },
    /// Digest is malformed (missing `sha256:` prefix, wrong length, etc.).
    #[error("malformed digest: {digest}")]
    MalformedDigest { digest: String },
    /// Any other error surfaced by the backing store (I/O, network, etc.).
    #[error("store backend error: {0}")]
    Backend(String),
}
