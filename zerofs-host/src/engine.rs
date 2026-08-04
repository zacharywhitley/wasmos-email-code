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

/// Variant of [`build_linker`] for consumers that want to serve
/// `wasi:filesystem` from ZeroFS's read-only ObjectStore shim (see
/// [`crate::backends::wasi_fs_ro`]) alongside the rest of wasmtime-wasi.
///
/// Wire: adds all wasmtime-wasi interfaces EXCEPT `wasi:filesystem/{types,
/// preopens}`, then plugs in our custom impl for those two. Any registered
/// `Backend::ReadOnlyObjectStore` in `HostState.ro_fs` becomes a wasi
/// preopen the guest / composed command sees.
///
/// Use `build_linker` when NO s3ro backends are registered (avoids the
/// custom-fs overhead + keeps behavior identical to earlier builds).
pub fn build_linker_with_ro_preopens<O: ObjectStoreObserver>(
    engine: &Engine,
) -> Result<Linker<HostState<O>>> {
    use crate::backends::wasi_fs_ro::wasi::filesystem as ro_fs;
    use wasmtime_wasi::cli::{WasiCli, WasiCliView};
    use wasmtime_wasi::clocks::{WasiClocks, WasiClocksView};
    use wasmtime_wasi::random::{WasiRandom, WasiRandomView};
    use wasmtime_wasi::sockets::{WasiSockets, WasiSocketsView};

    let mut linker: Linker<HostState<O>> = Linker::new(engine);

    // wasi:io (host-owned; shared with our custom fs + wasi:http if added).
    // The wasmtime-wasi-io helper does all three: error, poll, streams.
    wasmtime_wasi_io::add_to_linker_async(&mut linker)
        .map_err(anyhow::Error::from)
        .context("adding wasi:io")?;

    // Everything from wasmtime-wasi EXCEPT `wasi:filesystem/{types,preopens}`.
    // Mirrors wasmtime-wasi's own `add_to_linker_async` minus those two adds.
    use wasmtime_wasi::p2::bindings::{cli, clocks, random, sockets};
    let sockets_link_options = sockets::network::LinkOptions::default();
    let l = &mut linker;
    clocks::wall_clock::add_to_linker::<_, WasiClocks>(l, <HostState<O> as WasiClocksView>::clocks)?;
    clocks::monotonic_clock::add_to_linker::<_, WasiClocks>(
        l,
        <HostState<O> as WasiClocksView>::clocks,
    )?;
    random::random::add_to_linker::<_, WasiRandom>(l, <HostState<O> as WasiRandomView>::random)?;
    random::insecure::add_to_linker::<_, WasiRandom>(l, <HostState<O> as WasiRandomView>::random)?;
    random::insecure_seed::add_to_linker::<_, WasiRandom>(
        l,
        <HostState<O> as WasiRandomView>::random,
    )?;
    cli::exit::add_to_linker::<_, WasiCli>(l, <HostState<O> as WasiCliView>::cli)?;
    cli::environment::add_to_linker::<_, WasiCli>(l, <HostState<O> as WasiCliView>::cli)?;
    cli::stdin::add_to_linker::<_, WasiCli>(l, <HostState<O> as WasiCliView>::cli)?;
    cli::stdout::add_to_linker::<_, WasiCli>(l, <HostState<O> as WasiCliView>::cli)?;
    cli::stderr::add_to_linker::<_, WasiCli>(l, <HostState<O> as WasiCliView>::cli)?;
    cli::terminal_input::add_to_linker::<_, WasiCli>(l, <HostState<O> as WasiCliView>::cli)?;
    cli::terminal_output::add_to_linker::<_, WasiCli>(l, <HostState<O> as WasiCliView>::cli)?;
    cli::terminal_stdin::add_to_linker::<_, WasiCli>(l, <HostState<O> as WasiCliView>::cli)?;
    cli::terminal_stdout::add_to_linker::<_, WasiCli>(l, <HostState<O> as WasiCliView>::cli)?;
    cli::terminal_stderr::add_to_linker::<_, WasiCli>(l, <HostState<O> as WasiCliView>::cli)?;
    sockets::network::add_to_linker::<_, WasiSockets>(
        l,
        &sockets_link_options,
        <HostState<O> as WasiSocketsView>::sockets,
    )?;
    sockets::instance_network::add_to_linker::<_, WasiSockets>(
        l,
        <HostState<O> as WasiSocketsView>::sockets,
    )?;
    sockets::ip_name_lookup::add_to_linker::<_, WasiSockets>(
        l,
        <HostState<O> as WasiSocketsView>::sockets,
    )?;
    sockets::tcp::add_to_linker::<_, WasiSockets>(l, <HostState<O> as WasiSocketsView>::sockets)?;
    sockets::udp::add_to_linker::<_, WasiSockets>(l, <HostState<O> as WasiSocketsView>::sockets)?;

    // Custom wasi:filesystem shim over registered ObjectStore preopens.
    ro_fs::types::add_to_linker::<_, HasSelf<HostState<O>>>(&mut linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("adding ro-fs wasi:filesystem/types")?;
    ro_fs::preopens::add_to_linker::<_, HasSelf<HostState<O>>>(&mut linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("adding ro-fs wasi:filesystem/preopens")?;

    // Standard imports for the guest.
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
