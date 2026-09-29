//! Filesystem / object-store backends.
//!
//! * [`config::ObjectStoreConfig`] — env-driven factory for the primary
//!   object store the zerofs guest sees over its `object-store` WIT
//!   import.
//! * [`preopens::Backend`] + [`preopens::PreopenSpec`] — multi-backend
//!   `--preopen` wiring. Zerofs preopens are served by the guest's own
//!   `wasi:filesystem/preopens` export; ReadOnlyObjectStore preopens
//!   are served by [`wasi_fs_ro::WasiFsRoProvider`] (registered on
//!   HostImports with silent-last-wins WASI override semantics).

pub mod config;
pub mod preopens;
pub mod read_only;
pub mod wasi_fs_ro;

pub use config::ObjectStoreConfig;
pub use preopens::{parse_preopen_spec, Backend, PreopenKind, PreopenSpec};
pub use read_only::{ReadOnlyError, WriteTrappingObjectStore};
