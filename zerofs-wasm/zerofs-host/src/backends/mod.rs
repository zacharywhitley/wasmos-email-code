//! Filesystem / object-store backends.
//!
//! Two orthogonal concepts live here:
//!
//! * [`config::ObjectStoreConfig`] -- env-driven factory for the *primary*
//!   object store the zerofs guest sees over its `object-store` WIT import.
//!
//! * [`preopens::Backend`] + [`preopens::PreopenSpec`] -- multi-backend
//!   wiring. An operator can register N wasi preopens; each becomes a
//!   distinct preopened directory visible to the guest.
//!
//! Post-wasmos-bindgen migration (2026-09-28) the `wasi_fs_ro`
//! wasi:filesystem provider is removed pending a wasmos-native WASI-
//! provider hosting path (Slice 3f-like arc). `--preopen s3ro:` specs
//! now error at `Backend::register`; `--preopen zerofs:` continues to
//! work through the guest's own `wasi:filesystem/preopens` export.

pub mod config;
pub mod preopens;
pub mod read_only;

pub use config::ObjectStoreConfig;
pub use preopens::{parse_preopen_spec, Backend, PreopenKind, PreopenSpec};
pub use read_only::{ReadOnlyError, WriteTrappingObjectStore};
