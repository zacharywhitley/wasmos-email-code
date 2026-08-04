//! Shared native-host library for the ZeroFS wasip2 component. See crate-level
//! notes in `Cargo.toml`.

#[allow(warnings)]
pub mod bindings;
pub mod aead_host;
pub mod compression_host;
pub mod backends;
pub mod engine;
pub mod object_store_impl;
pub mod state;
pub mod stats;

#[cfg(feature = "native-zerofs")]
pub mod zfs_worker;

#[cfg(test)]
mod backends_tests;
#[cfg(test)]
mod state_tests;
#[cfg(test)]
mod stats_tests;

pub use backends::{
    parse_preopen_spec, Backend, ObjectStoreConfig, PreopenKind, PreopenSpec, ReadOnlyError,
    WriteTrappingObjectStore,
};
pub use bindings::ZerofsComponent;
pub use engine::{build_engine, build_linker, build_linker_with_ro_preopens};
pub use state::{HostState, StateBuilder};
pub use stats::{AtomicStatsObserver, NoopObserver, ObjectStoreObserver, OpKind, StatsSnapshot};

#[cfg(feature = "native-zerofs")]
pub use zfs_worker::ZfsHandle;
