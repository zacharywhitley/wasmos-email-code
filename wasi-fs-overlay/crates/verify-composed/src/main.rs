//! wasi-fs-overlay end-to-end composition smoke test.
//!
//! Unlike `crates/verify`, which shortcuts the adapters and drives
//! the overlay decorator through native in-memory backings, this
//! harness exercises the full production stack:
//!
//! ```text
//!     verify-composed  (this binary)
//!            │  calls exported wasi:filesystem
//!            ▼
//!     ┌───────────────────────────────────────┐
//!     │           composed.wasm               │
//!     │  overlay + adapter-base + adapter-overlay
//!     │  (produced by `wac plug`)             │
//!     └──┬─────────────────────────────────┬──┘
//!        │ imports wasi:filesystem         │
//!        ▼                                 ▼
//!     ┌──────────────┐               ┌──────────────┐
//!     │ base tempdir │               │overlay tempdir│
//!     │ (host fs)    │               │ (host fs)    │
//!     └──────────────┘               └──────────────┘
//! ```
//!
//! Every backing operation therefore round-trips through
//! wasi:filesystem, the adapter, `overlay-fs:backing`, the overlay
//! decorator, and back out through wasi:filesystem — the whole shape
//! a real user would compose.
//!
//! # The one wasi:filesystem shared by two adapters problem
//!
//! `wac plug` unifies same-named imports across plugs. Both adapters
//! import `wasi:filesystem/{types,preopens}@0.2.12`, so the resulting
//! composed component has ONE import for each — meaning the wasmtime
//! host only gets to plug in one wasi:filesystem provider, but the
//! two adapters need distinct roots (a real base directory and a
//! real overlay directory).
//!
//! Workaround: install a stateful `wasi:filesystem/preopens` host
//! impl (shadowing wasmtime-wasi's default) that returns a different
//! single-element preopen list on each call. Since each adapter
//! calls `get-directories()` exactly once (behind a `OnceCell`), the
//! first call feeds adapter-base its root and the second call feeds
//! adapter-overlay its root. The underlying wasi:filesystem/types
//! interface (open-at, read, write, etc.) is served by wasmtime-wasi
//! normally — the descriptors themselves know which host directory
//! they wrap. See `HostState::get_directories` for the counter.
//!
//! If you break the ordering assumption (e.g. the overlay decorator
//! starts calling the overlay-store before the base-store), this
//! harness will misroute the second adapter's operations. Trip-wire:
//! the scenarios inspect the tempdirs after each op; a swap would
//! immediately show up as "write landed in base, not overlay".

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Result, anyhow, bail};
use cap_std::ambient_authority;
use tempfile::TempDir;
use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceAny, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::filesystem::{Descriptor, Dir};
use wasmtime_wasi::p2::bindings::filesystem::preopens as wasi_preopens;
use wasmtime_wasi::{DirPerms, FilePerms, OpenMode, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// Bindgen against a locally-declared world that captures just the
// exports we exercise. Deps (wasi:filesystem, wasi:io) are pulled
// from the overlay crate's WIT tree — we don't modify it, just read.
wasmtime::component::bindgen!({
    inline: "
        package verify:composed@0.1.0;
        world composed {
            export wasi:filesystem/types@0.2.12;
            export wasi:filesystem/preopens@0.2.12;
            export wasi:io/error@0.2.12;
            export wasi:io/poll@0.2.12;
            export wasi:io/streams@0.2.12;
        }
    ",
    path: "../overlay/wit",
});

use crate::exports::wasi::filesystem::types::{
    DescriptorFlags, ErrorCode, OpenFlags, PathFlags,
};

// -----------------------------------------------------------------------------
// Host state
// -----------------------------------------------------------------------------

struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    // The two host-side directory descriptors handed out to the two
    // adapters on their first (and only) `get-directories` call.
    // Wrapped in `Descriptor::Dir(Dir::new(...))` for the wasmtime-wasi
    // types::* host to operate on.
    base_desc: Descriptor,
    overlay_desc: Descriptor,
    // How many times the adapters have called `preopens.get-directories`.
    // 0 → next call yields base; 1 → next yields overlay; else both.
    preopen_call_count: usize,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl wasi_preopens::Host for HostState {
    fn get_directories(&mut self) -> wasmtime::Result<Vec<(Resource<Descriptor>, String)>> {
        let n = self.preopen_call_count;
        self.preopen_call_count += 1;
        // ORDERING: the overlay decorator's `resolve(path)` calls
        // `overlay-store.stat` BEFORE `base-store.stat` for every
        // non-root lookup (see overlay/src/backing.rs). Consequently
        // adapter-overlay's `OnceCell` initializes on the first
        // backing call and adapter-base's on a later call. So:
        //   1st call → adapter-overlay  → hand it the overlay tempdir
        //   2nd call → adapter-base     → hand it the base tempdir
        //
        // If the overlay decorator ever swaps to base-first lookup,
        // this mapping needs to flip. The scenarios below inspect
        // the tempdirs on disk, so a bad ordering shows up
        // immediately as "write landed in the wrong tempdir".
        //
        // Both descriptors get their guest-visible path as "/" — the
        // adapters take `dirs.next().0` as the root regardless of the
        // string, but "/" matches what a normal host preopen returns.
        match n {
            0 => {
                let overlay = self.table.push(self.overlay_desc.clone())?;
                Ok(vec![(overlay, "/".into())])
            }
            1 => {
                let base = self.table.push(self.base_desc.clone())?;
                Ok(vec![(base, "/".into())])
            }
            _ => {
                // Defensive: any further caller sees both preopens.
                let base = self.table.push(self.base_desc.clone())?;
                let overlay = self.table.push(self.overlay_desc.clone())?;
                Ok(vec![(overlay, "/".into()), (base, "/".into())])
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Setup helpers
// -----------------------------------------------------------------------------

fn open_dir_as_descriptor(path: &Path) -> Result<Descriptor> {
    let dir = cap_std::fs::Dir::open_ambient_dir(path, ambient_authority())?;
    Ok(Descriptor::Dir(Dir::new(
        dir,
        DirPerms::all(),
        FilePerms::all(),
        OpenMode::READ | OpenMode::WRITE,
        // The overlay + adapters run synchronously via
        // wasmtime-wasi's sync bindings, which drives cap-std ops on
        // the calling thread. Allow that.
        true,
    )))
}

fn seed_base(dir: &Path) -> Result<()> {
    fs::write(dir.join("hello"), b"from-base")?;
    fs::create_dir(dir.join("data"))?;
    fs::write(dir.join("data/one"), b"one")?;
    fs::write(dir.join("data/two"), b"two")?;
    Ok(())
}

/// Shell out to `wac plug` to fuse the three components into one.
/// Kept as a subprocess call because that's the shape a real user
/// composes with — an in-process wasmtime composition would be
/// closer to the metal but further from what people ship.
fn compose(
    out_dir: &Path,
    base_adapter: &Path,
    overlay_adapter: &Path,
    overlay: &Path,
) -> Result<PathBuf> {
    let out = out_dir.join("composed.wasm");
    let status = Command::new("wac")
        .args([
            "plug",
            "--plug",
            base_adapter.to_str().unwrap(),
            "--plug",
            overlay_adapter.to_str().unwrap(),
            overlay.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ])
        .status()
        .map_err(|e| anyhow!("failed to spawn `wac plug`: {e}"))?;
    if !status.success() {
        bail!("`wac plug` exited with status {status}");
    }
    Ok(out)
}

/// Returns true iff `wac --version` succeeds. Used to skip cleanly
/// when the composition tool isn't installed. Silences stdout/stderr
/// so a version-string echo doesn't muddy the harness output.
fn wac_available() -> bool {
    use std::process::Stdio;
    Command::new("wac")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn build_store(
    engine: &Engine,
    base_dir: &Path,
    overlay_dir: &Path,
) -> Result<Store<HostState>> {
    let base_desc = open_dir_as_descriptor(base_dir)?;
    let overlay_desc = open_dir_as_descriptor(overlay_dir)?;
    let state = HostState {
        wasi: WasiCtxBuilder::new().build(),
        table: ResourceTable::new(),
        base_desc,
        overlay_desc,
        preopen_call_count: 0,
    };
    Ok(Store::new(engine, state))
}

fn build_linker(engine: &Engine) -> Result<Linker<HostState>> {
    let mut linker: Linker<HostState> = Linker::new(engine);
    // Enable shadowing so our preopens override can replace
    // wasmtime-wasi's default (registered next).
    linker.allow_shadowing(true);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    // Overwrite the preopens interface with our counter-based version.
    wasi_preopens::add_to_linker::<_, HasSelf<HostState>>(&mut linker, |s| s)?;
    Ok(linker)
}

fn instantiate(
    engine: &Engine,
    composed_wasm: &Path,
    linker: &Linker<HostState>,
    store: &mut Store<HostState>,
) -> Result<Composed> {
    let component = Component::from_file(engine, composed_wasm)?;
    let bindings = Composed::instantiate(&mut *store, &component, linker)?;
    Ok(bindings)
}

// -----------------------------------------------------------------------------
// Main
// -----------------------------------------------------------------------------

fn main() -> Result<()> {
    if !wac_available() {
        println!(
            "verify-composed: `wac` not in PATH — skipping the composition smoke test. \
             Install it with `cargo install wac-cli` to run this harness."
        );
        return Ok(());
    }

    // Locate the three wasm artifacts. Paths mirror the pattern used
    // by `crates/verify` — we assume the wasm32-wasip1 build has run.
    let root = format!("{}/../../target/wasm32-wasip1/debug", env!("CARGO_MANIFEST_DIR"));
    let base_wasm = PathBuf::from(&root).join("adapter_base.wasm");
    let overlay_adapter_wasm = PathBuf::from(&root).join("adapter_overlay.wasm");
    let overlay_wasm = PathBuf::from(&root).join("overlay.wasm");
    for p in [&base_wasm, &overlay_adapter_wasm, &overlay_wasm] {
        if !p.exists() {
            bail!(
                "missing wasm artifact: {}\nrun `cargo component build -p adapter-base -p adapter-overlay -p overlay` first",
                p.display()
            );
        }
    }

    // Two fresh tempdirs, one per adapter's backing preopen.
    let base_tempdir = TempDir::new()?;
    let overlay_tempdir = TempDir::new()?;
    seed_base(base_tempdir.path())?;
    println!(
        "harness: base tempdir = {}\nharness: overlay tempdir = {}",
        base_tempdir.path().display(),
        overlay_tempdir.path().display()
    );

    // Compose the three .wasm files into one.
    let compose_out = tempfile::tempdir()?;
    let composed_wasm = compose(
        compose_out.path(),
        &base_wasm,
        &overlay_adapter_wasm,
        &overlay_wasm,
    )?;
    println!("harness: composed component at {}", composed_wasm.display());

    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config)?;
    let linker = build_linker(&engine)?;

    // -------- Run 1: exercise scenarios against a fresh instance ----------
    let mut store = build_store(&engine, base_tempdir.path(), overlay_tempdir.path())?;
    let bindings = instantiate(&engine, &composed_wasm, &linker, &mut store)?;

    let mut passes = 0usize;
    let mut fails = 0usize;
    type Scenario = fn(
        &Composed,
        &mut Store<HostState>,
        &Path,
        &Path,
    ) -> Result<()>;
    let scenarios: &[(&str, Scenario)] = &[
        ("preopen_returns_root", scenario_preopen_returns_root),
        ("read_base_only_file", scenario_read_base_only),
        ("write_creates_in_overlay", scenario_write_creates_in_overlay),
        ("copy_up_on_write", scenario_copy_up_on_write),
        ("whiteout_hides_base", scenario_whiteout_hides_base),
        ("merged_readdir_after_whiteout", scenario_merged_readdir),
    ];
    for (name, f) in scenarios {
        match f(&bindings, &mut store, base_tempdir.path(), overlay_tempdir.path()) {
            Ok(()) => {
                passes += 1;
                println!("PASS  {name}");
            }
            Err(e) => {
                fails += 1;
                println!("FAIL  {name}: {e:#}");
            }
        }
    }

    // -------- Run 2: persistence check — drop everything, re-mount --------
    // Proves the writes actually landed on the host filesystem through
    // wasi:filesystem, not just in wasm memory that vanishes with the
    // store.
    drop(bindings);
    drop(store);
    let mut store2 = build_store(&engine, base_tempdir.path(), overlay_tempdir.path())?;
    let bindings2 = instantiate(&engine, &composed_wasm, &linker, &mut store2)?;
    match scenario_persistence(&bindings2, &mut store2) {
        Ok(()) => {
            passes += 1;
            println!("PASS  persistence_after_remount");
        }
        Err(e) => {
            fails += 1;
            println!("FAIL  persistence_after_remount: {e:#}");
        }
    }

    println!("---\nresult: {passes} passed, {fails} failed");
    if fails > 0 {
        std::process::exit(1);
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Scenarios
// -----------------------------------------------------------------------------

fn root(bindings: &Composed, store: &mut Store<HostState>) -> Result<ResourceAny> {
    let dirs = bindings
        .wasi_filesystem_preopens()
        .call_get_directories(&mut *store)?;
    let (desc, _path) = dirs
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("no preopen from composed component"))?;
    Ok(desc)
}

fn scenario_preopen_returns_root(
    bindings: &Composed,
    store: &mut Store<HostState>,
    _base: &Path,
    _overlay: &Path,
) -> Result<()> {
    let dirs = bindings
        .wasi_filesystem_preopens()
        .call_get_directories(&mut *store)?;
    if dirs.len() != 1 {
        bail!("expected exactly one exported preopen, got {}", dirs.len());
    }
    if dirs[0].1 != "/" {
        bail!("expected exported preopen path `/`, got {:?}", dirs[0].1);
    }
    Ok(())
}

fn scenario_read_base_only(
    bindings: &Composed,
    store: &mut Store<HostState>,
    _base: &Path,
    _overlay: &Path,
) -> Result<()> {
    let r = root(bindings, store)?;
    let d = bindings.wasi_filesystem_types().descriptor();
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "hello",
            OpenFlags::empty(),
            DescriptorFlags::READ,
        )?
        .map_err(|e| anyhow!("open-at: {:?}", e))?;
    let (bytes, _eof) = d
        .call_read(&mut *store, fh, 128, 0)?
        .map_err(|e| anyhow!("read: {:?}", e))?;
    if bytes != b"from-base" {
        bail!("expected `from-base`, got {:?}", String::from_utf8_lossy(&bytes));
    }
    Ok(())
}

fn scenario_write_creates_in_overlay(
    bindings: &Composed,
    store: &mut Store<HostState>,
    base: &Path,
    overlay: &Path,
) -> Result<()> {
    let r = root(bindings, store)?;
    let d = bindings.wasi_filesystem_types().descriptor();
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "new-file",
            OpenFlags::CREATE,
            DescriptorFlags::WRITE,
        )?
        .map_err(|e| anyhow!("open-at CREATE: {:?}", e))?;
    let n = d
        .call_write(&mut *store, fh, b"only-in-overlay", 0)?
        .map_err(|e| anyhow!("write: {:?}", e))?;
    if n != b"only-in-overlay".len() as u64 {
        bail!("short write: {n}");
    }
    // Force any adapter-side buffering to hit the host so the on-disk
    // check below is reliable.
    d.call_sync(&mut *store, fh)?.ok(); // best-effort

    // The write must have landed on the overlay tempdir and NOT on the
    // base tempdir — that's the whole point of overlay semantics.
    let overlay_bytes = fs::read(overlay.join("new-file"))
        .map_err(|e| anyhow!("overlay tempdir missing new-file: {e}"))?;
    if overlay_bytes != b"only-in-overlay" {
        bail!("overlay tempdir has wrong bytes: {:?}", String::from_utf8_lossy(&overlay_bytes));
    }
    if base.join("new-file").exists() {
        bail!("write leaked into base tempdir");
    }
    Ok(())
}

fn scenario_copy_up_on_write(
    bindings: &Composed,
    store: &mut Store<HostState>,
    base: &Path,
    overlay: &Path,
) -> Result<()> {
    let r = root(bindings, store)?;
    let d = bindings.wasi_filesystem_types().descriptor();
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "hello",
            OpenFlags::empty(),
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )?
        .map_err(|e| anyhow!("open-at RW hello: {:?}", e))?;
    d.call_write(&mut *store, fh, b"!!", 9)?
        .map_err(|e| anyhow!("write !!: {:?}", e))?;
    d.call_sync(&mut *store, fh)?.ok();

    let overlay_hello = fs::read(overlay.join("hello"))
        .map_err(|e| anyhow!("overlay tempdir missing hello after copy-up: {e}"))?;
    if overlay_hello != b"from-base!!" {
        bail!(
            "copy-up produced wrong bytes in overlay: {:?}",
            String::from_utf8_lossy(&overlay_hello)
        );
    }
    let base_hello = fs::read(base.join("hello"))?;
    if base_hello != b"from-base" {
        bail!(
            "base tempdir's hello was modified during copy-up: {:?}",
            String::from_utf8_lossy(&base_hello)
        );
    }
    Ok(())
}

fn scenario_whiteout_hides_base(
    bindings: &Composed,
    store: &mut Store<HostState>,
    base: &Path,
    overlay: &Path,
) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    let r = root(bindings, store)?;
    d.call_unlink_file_at(&mut *store, r, "data/one")?
        .map_err(|e| anyhow!("unlink data/one: {:?}", e))?;

    let r2 = root(bindings, store)?;
    match d.call_stat_at(&mut *store, r2, PathFlags::empty(), "data/one")? {
        Err(ErrorCode::NoEntry) => {}
        Ok(_) => bail!("stat-at still sees the file after unlink"),
        Err(other) => bail!("stat-at wrong error: {:?}", other),
    }

    // The overlay tempdir should now have data/.wh.one as the whiteout
    // marker, and the base tempdir's data/one should still be there.
    if !overlay.join("data/.wh.one").is_file() {
        bail!("whiteout marker not written to overlay tempdir");
    }
    if !base.join("data/one").exists() {
        bail!("base tempdir's data/one was deleted (should be untouched)");
    }
    Ok(())
}

fn scenario_merged_readdir(
    bindings: &Composed,
    store: &mut Store<HostState>,
    _base: &Path,
    _overlay: &Path,
) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    let r = root(bindings, store)?;
    let data_fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "data",
            OpenFlags::DIRECTORY,
            DescriptorFlags::READ,
        )?
        .map_err(|e| anyhow!("open data/: {:?}", e))?;
    let stream = d
        .call_read_directory(&mut *store, data_fh)?
        .map_err(|e| anyhow!("read-directory: {:?}", e))?;

    let stream_iface = bindings.wasi_filesystem_types().directory_entry_stream();
    let mut names = BTreeSet::new();
    loop {
        match stream_iface
            .call_read_directory_entry(&mut *store, stream)?
            .map_err(|e| anyhow!("read-entry: {:?}", e))?
        {
            Some(entry) => {
                names.insert(entry.name);
            }
            None => break,
        }
    }
    // After the whiteout scenario ran, `data/` should show only `two`.
    let expected: BTreeSet<String> = ["two".to_string()].into_iter().collect();
    if names != expected {
        bail!("merged readdir: expected {expected:?}, got {names:?}");
    }
    Ok(())
}

/// After dropping the wasmtime store and re-instantiating the composed
/// component fresh, the overlay tempdir's copy-up + whiteout state
/// from run 1 should still be visible: `hello` reads back as
/// `from-base!!`, and `data/one` is still absent.
fn scenario_persistence(
    bindings: &Composed,
    store: &mut Store<HostState>,
) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    let r = root(bindings, store)?;
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "hello",
            OpenFlags::empty(),
            DescriptorFlags::READ,
        )?
        .map_err(|e| anyhow!("open hello: {:?}", e))?;
    let (bytes, _eof) = d
        .call_read(&mut *store, fh, 128, 0)?
        .map_err(|e| anyhow!("read hello: {:?}", e))?;
    if bytes != b"from-base!!" {
        bail!(
            "expected persisted `from-base!!`, got {:?}",
            String::from_utf8_lossy(&bytes)
        );
    }

    let r2 = root(bindings, store)?;
    match d.call_stat_at(&mut *store, r2, PathFlags::empty(), "data/one")? {
        Err(ErrorCode::NoEntry) => {}
        Ok(_) => bail!("data/one visible after remount — whiteout didn't persist"),
        Err(other) => bail!("stat-at wrong error post-remount: {:?}", other),
    }
    Ok(())
}
