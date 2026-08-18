//! `wasmos-artifact-cache` — Phase D1 (provision side) of the WasmOS
//! delivery layer.
//!
//! Accepted in [ADR-0017]. Full design in
//! [docs/design/wasmos-delivery.md]. This crate is the host-side
//! implementation of the guest contract in
//! `wit/deps/host-artifact-fetch/fetch.wit` for the provision-mode
//! lane (Wasmtime, WAMR, native embedders).
//!
//! [ADR-0017]: ../../../docs/adr/ADR-0017-wasmos-delivery.md
//! [docs/design/wasmos-delivery.md]: ../../../docs/design/wasmos-delivery.md
//!
//! ## Contract
//!
//! The public shape mirrors the WIT interface: `fetch(digest) ->
//! Result<Vec<u8>, FetchError>`. Host obligations from
//! `fetch.wit:53-60`:
//!
//! - Verify returned bytes hash to `digest` before returning.
//! - May consult multiple sources in any order.
//! - Should apply a bounded size limit; callers requesting unbounded
//!   artifacts must handle `resource-exhausted`.
//! - Must not block indefinitely (timeouts are the caller's concern
//!   at composition time).
//!
//! The error variants map 1:1 onto the WIT error taxonomy — see
//! [`FetchError`].
//!
//! ## Sources
//!
//! An [`ArtifactSource`] resolves a digest to bytes. Two
//! implementations ship in-crate at D1:
//!
//! - [`FsCache`] — filesystem-backed CAS at the layout named in
//!   design §15.1.
//! - [`MemoryCache`] — in-process HashMap. For tests and for
//!   short-lived embedders.
//!
//! Later phases add an OCI registry client and an HTTPS client.
//! [`Composed`] chains sources in fallback order.
//!
//! ## Scope
//!
//! D1 lands the shape and the filesystem/in-memory sources. Signed
//! manifest envelopes (D2), the Service Worker (D3), Wizer + per-
//! machine snapshot caching (D4), and the CDN topology (D5) are
//! sequenced follow-ons per ADR-0017 §Phased-implementation.
//!
//! This crate is `std`. It is not part of the `no_std` pre-boot
//! provisioner (`wasmos-runtime-provider`); it is a runtime service
//! satisfying guest fetch calls after the runtime is up.

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

pub mod digest;
pub mod error;
pub mod source;

mod fs_cache;
mod memory_cache;

pub use digest::{Digest, DigestAlgo};
pub use error::FetchError;
pub use fs_cache::FsCache;
pub use memory_cache::MemoryCache;
pub use source::{ArtifactSource, Composed, WritableSource};
