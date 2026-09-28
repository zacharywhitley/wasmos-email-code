//! Filesystem / object-store backends.
//!
//! Two orthogonal concepts live here:
//!
//! * [`config::ObjectStoreConfig`] -- env-driven factory for the *primary*
//!   object store the zerofs guest sees over its `object-store` WIT import.
//!   Historically the only knob; retained unchanged for backwards compat with
//!   `ZEROFS_S3_*` / `AWS_*` / `ZEROFS_SIM_LATENCY_MS`.
//!
//! * [`preopens::Backend`] + [`preopens::PreopenSpec`] -- multi-backend
//!   wiring. An operator can register N wasi preopens, each backed by a
//!   different [`Backend`] variant, via the CLI's repeatable `--preopen`
//!   flag. Zerofs is one variant; ReadOnlyObjectStore is another; more
//!   (OPFS via a JS host, memory-only, http-directory-listing) can slot in
//!   as future variants without touching the code that registers them.
//!
//! See `docs/backends.md` for the surface + how to add a new variant.

pub mod config;
pub mod preopens;
pub mod read_only;
pub mod wasi_fs_ro;

#[cfg(test)]
mod wasi_fs_ro_tests;

pub use config::ObjectStoreConfig;
pub use preopens::{parse_preopen_spec, Backend, PreopenKind, PreopenSpec};
pub use read_only::{ReadOnlyError, WriteTrappingObjectStore};
