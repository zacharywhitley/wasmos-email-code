//! Wasmtime `Engine` + `Linker` construction. Wraps the wasi + object-store
//! linker wiring the three binaries duplicated.
//!
//! Note: `Config::async_support` is a no-op deprecation on wasmtime 47 (async
//! support is always on when the API requires it); we still set nothing on
//! `Config` here but keep this seam so consumers get one place to tune it.

use anyhow::{Context, Result};
use wasmtime::component::{HasSelf, Linker};
use wasmtime::{Config, Engine};

use crate::bindings::tegmentum::aead_algorithm::cipher_provider;
use crate::bindings::tegmentum::compression_algorithm::compression_provider;
use crate::bindings::zerofs;
use crate::state::HostState;
use crate::stats::ObjectStoreObserver;

/// Build the standard wasmtime `Engine` for driving the ZeroFS guest.
pub fn build_engine() -> Result<Engine> {
    let config = Config::new();
    Engine::new(&config).map_err(anyhow::Error::from)
}

/// Build a linker preloaded with wasmtime-wasi (async) + the object-store
/// import. Consumers add anything else they need (wasi:http, etc.) on top.
pub fn build_linker<O: ObjectStoreObserver>(engine: &Engine) -> Result<Linker<HostState<O>>> {
    let mut linker: Linker<HostState<O>> = Linker::new(engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .map_err(anyhow::Error::from)
        .context("adding wasi to linker")?;
    zerofs::component::object_store::add_to_linker::<_, HasSelf<HostState<O>>>(&mut linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("adding object-store import")?;
    cipher_provider::add_to_linker::<_, HasSelf<HostState<O>>>(&mut linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("adding aead cipher-provider import")?;
    compression_provider::add_to_linker::<_, HasSelf<HostState<O>>>(&mut linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("adding compression compression-provider import")?;
    Ok(linker)
}
