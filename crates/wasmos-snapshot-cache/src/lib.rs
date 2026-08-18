//! `wasmos-snapshot-cache` — Phase D4 (provision side) of the
//! WasmOS delivery layer.
//!
//! Accepted in [ADR-0017]. Full design in
//! [docs/design/wasmos-delivery.md] §12.3. The store persists what
//! the delivery layer computed on first boot so subsequent boots
//! on the same machine skip:
//!
//! - manifest parse
//! - manifest digest walk
//! - signature verification (the verified `kid` is retained as an
//!   audit trail, but the cryptographic check does not re-run)
//!
//! [ADR-0017]: ../../../docs/adr/ADR-0017-wasmos-delivery.md
//! [docs/design/wasmos-delivery.md]: ../../../docs/design/wasmos-delivery.md
//!
//! ## What is (and is not) in the snapshot
//!
//! The snapshot is the delivery layer's own product. It does NOT
//! contain artifact bytes — those live in the CAS
//! (`wasmos-artifact-cache::FsCache`) already, keyed by their own
//! digests. Duplicating them here would waste storage and add a
//! second consistency invariant to maintain.
//!
//! The [`Snapshot::extensions`] map is the seam where higher
//! layers attach their own snapshot bytes:
//!
//! - The ADR-0006 §11 capability resolver attaches its resolved
//!   graph output.
//! - The wac-plug composition step attaches the composed artifact
//!   digest(s).
//! - The D1-instantiate follow-up attaches Wizered wasmos-init
//!   post-init linear-memory bytes.
//!
//! Each higher layer owns a well-known extension key so it can
//! find its bytes back on a warm boot.
//!
//! ## Cache key
//!
//! Blake3 of the manifest bytes exactly as delivered. Any change
//! to the manifest — a new component digest, a re-ordered field,
//! a new metadata entry — produces a new key and invalidates the
//! prior snapshot. Safe worst case: the layer rebuilds the
//! snapshot on the next boot.
//!
//! ## Invalidation
//!
//! Automatic on manifest-hash change (the key changes). Explicit
//! via [`SnapshotStore::delete`] for callers that detect trust or
//! extension staleness independently (e.g. a rotated trust root
//! invalidates prior `verified_kid`s under the same manifest).

#![warn(clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

pub mod error;
pub mod key;
pub mod store;
pub mod types;

mod fs_store;
mod memory_store;

pub use error::SnapshotError;
pub use fs_store::FsSnapshotStore;
pub use key::SnapshotKey;
pub use memory_store::MemorySnapshotStore;
pub use store::SnapshotStore;
pub use types::Snapshot;

/// [`Snapshot::extensions`] key reserved for the Wizered
/// `wasmos-init` post-init linear-memory snapshot.
///
/// See ADR-0017 §D4 (per-machine snapshot cache) and
/// `docs/design/wasmos-delivery.md` §12.4 — Wizering `wasmos-init`
/// is the first-tier win because its post-init state (Phases 1-4)
/// is machine-invariant, so the same snapshot bytes are reusable
/// across every boot on the same origin/host.
///
/// Value shape: opaque byte-string owned by the D1-instantiate
/// follow-up. Higher layers write and read only through this
/// constant so a rename lands in one place. The `v1` tag is a
/// hard rev — bumping to `v2` invalidates prior snapshots (a
/// stale value under `v1` is safe because the [`Snapshot`] cache
/// key is the manifest digest; a new wasmos-init digest picks a
/// new cache entry).
pub const WIZER_WASMOS_INIT_EXTENSION_KEY: &str = "wizer:wasmos-init:v1";
