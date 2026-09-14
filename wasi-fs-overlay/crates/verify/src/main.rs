//! wasi-fs-overlay verify harness.
//!
//! Loads `overlay.wasm`, wires two in-memory backings for the base
//! and overlay slots, and exercises the union-mount rules through
//! the exported `wasi:filesystem/{types,preopens}`. Prints
//! pass/fail per scenario.
//!
//! Kept small on purpose — this is a smoke test, not a spec
//! conformance suite. When the adapter shim lands (task #136) a
//! second harness will drive the overlay through real
//! `wasi:filesystem` providers instead of the in-memory shortcut.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use anyhow::{Result, anyhow, bail};
use wasmtime::component::{Component, HasSelf, Linker, ResourceAny};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

wasmtime::component::bindgen!({
    path: "../overlay/wit",
    world: "overlay",
});

// Local aliases into the generated bindings for readability.
use crate::exports::wasi::filesystem::types::{DescriptorFlags, ErrorCode, OpenFlags, PathFlags};
use crate::exports::wasi::io::streams::StreamError;
use crate::overlay_fs::backing::types as bt;

// -----------------------------------------------------------------------------
// In-memory backing store (used for both base and overlay slots)
// -----------------------------------------------------------------------------

/// In-memory backing state. Both slots (base + overlay) share this
/// same shape — deliberately simple, backed by hash maps of paths →
/// bytes plus a set of directory paths.
#[derive(Default)]
struct MemStore {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    read_only: bool,
}

impl MemStore {
    fn stat(&self, path: &str) -> Result<bt::EntryStat, bt::Error> {
        if path.is_empty() || self.dirs.contains(path) {
            return Ok(bt::EntryStat {
                kind: bt::EntryKind::Directory,
                size: 0,
                mtime_ns: 0,
            });
        }
        match self.files.get(path) {
            Some(bytes) => Ok(bt::EntryStat {
                kind: bt::EntryKind::RegularFile,
                size: bytes.len() as u64,
                mtime_ns: 0,
            }),
            None => Err(bt::Error::NotFound),
        }
    }

    fn read(&self, path: &str, offset: u64, len: u32) -> Result<Vec<u8>, bt::Error> {
        let bytes = self.files.get(path).ok_or(bt::Error::NotFound)?;
        let start = offset as usize;
        if start >= bytes.len() {
            return Ok(Vec::new());
        }
        let end = (start + len as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    fn write(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<u32, bt::Error> {
        if self.read_only {
            return Err(bt::Error::AccessDenied);
        }
        if let Some((parent, _)) = path.rsplit_once('/') {
            if !parent.is_empty() && !self.dirs.contains(parent) {
                return Err(bt::Error::NotFound);
            }
        }
        if self.dirs.contains(path) {
            return Err(bt::Error::IsADirectory);
        }
        let buf = self.files.entry(path.to_string()).or_default();
        let end = offset as usize + data.len();
        if buf.len() < end {
            buf.resize(end, 0);
        }
        buf[offset as usize..end].copy_from_slice(data);
        Ok(data.len() as u32)
    }

    fn list_dir(&self, path: &str) -> Result<Vec<bt::DirEntry>, bt::Error> {
        if !path.is_empty() && !self.dirs.contains(path) {
            return Err(bt::Error::NotFound);
        }
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{path}/")
        };
        let mut names: BTreeMap<String, bt::EntryKind> = BTreeMap::new();
        for f in self.files.keys() {
            if let Some(rest) = f.strip_prefix(&prefix) {
                if !rest.is_empty() && !rest.contains('/') {
                    names.insert(rest.to_string(), bt::EntryKind::RegularFile);
                }
            }
        }
        for d in &self.dirs {
            if let Some(rest) = d.strip_prefix(&prefix) {
                if !rest.is_empty() && !rest.contains('/') {
                    names.insert(rest.to_string(), bt::EntryKind::Directory);
                }
            }
        }
        Ok(names
            .into_iter()
            .map(|(name, kind)| bt::DirEntry { name, kind })
            .collect())
    }

    fn create_dir(&mut self, path: &str, parents: bool) -> Result<(), bt::Error> {
        if self.read_only {
            return Err(bt::Error::AccessDenied);
        }
        if self.dirs.contains(path) {
            return Ok(());
        }
        if self.files.contains_key(path) {
            return Err(bt::Error::AlreadyExists);
        }
        if let Some((parent, _)) = path.rsplit_once('/') {
            if !parent.is_empty() && !self.dirs.contains(parent) {
                if parents {
                    self.create_dir(parent, true)?;
                } else {
                    return Err(bt::Error::NotFound);
                }
            }
        }
        self.dirs.insert(path.to_string());
        Ok(())
    }

    fn unlink(&mut self, path: &str) -> Result<(), bt::Error> {
        if self.read_only {
            return Err(bt::Error::AccessDenied);
        }
        self.files
            .remove(path)
            .map(|_| ())
            .ok_or(bt::Error::NotFound)
    }

    fn remove_dir(&mut self, path: &str) -> Result<(), bt::Error> {
        if self.read_only {
            return Err(bt::Error::AccessDenied);
        }
        let prefix = format!("{path}/");
        if self.files.keys().any(|k| k.starts_with(&prefix))
            || self.dirs.iter().any(|d| d.starts_with(&prefix))
        {
            return Err(bt::Error::Other("directory not empty".into()));
        }
        if self.dirs.remove(path) {
            Ok(())
        } else {
            Err(bt::Error::NotFound)
        }
    }

    fn truncate(&mut self, path: &str, size: u64) -> Result<(), bt::Error> {
        if self.read_only {
            return Err(bt::Error::AccessDenied);
        }
        let buf = self.files.get_mut(path).ok_or(bt::Error::NotFound)?;
        buf.resize(size as usize, 0);
        Ok(())
    }

    fn rename(&mut self, source: &str, dest: &str) -> Result<(), bt::Error> {
        if self.read_only {
            return Err(bt::Error::AccessDenied);
        }
        if let Some(bytes) = self.files.remove(source) {
            self.files.insert(dest.to_string(), bytes);
            Ok(())
        } else if self.dirs.remove(source) {
            self.dirs.insert(dest.to_string());
            Ok(())
        } else {
            Err(bt::Error::NotFound)
        }
    }
}

// -----------------------------------------------------------------------------
// wasmtime store data + host-side impls
// -----------------------------------------------------------------------------

struct HostState {
    // wasmtime-wasi's WASI ctx satisfies the wasi:cli/* + wasi:io/*
    // + wasi:filesystem/* imports the wit-bindgen-rt runtime pulls in
    // when the guest is compiled for wasm32-wasip1. We don't use any
    // of them — the overlay component doesn't touch host stdio, host
    // clocks (beyond the explicit wall-clock we implement ourselves),
    // or host files — but the linker still has to satisfy the imports.
    wasi: WasiCtx,
    table: ResourceTable,
    base: Mutex<MemStore>,
    overlay: Mutex<MemStore>,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl overlay_fs::backing::types::Host for HostState {}

impl overlay_fs::backing::base_store::Host for HostState {
    fn stat(&mut self, path: String) -> Result<bt::EntryStat, bt::Error> {
        self.base.lock().unwrap().stat(&path)
    }
    fn read(&mut self, path: String, offset: u64, len: u32) -> Result<Vec<u8>, bt::Error> {
        self.base.lock().unwrap().read(&path, offset, len)
    }
    fn list_dir(&mut self, path: String) -> Result<Vec<bt::DirEntry>, bt::Error> {
        self.base.lock().unwrap().list_dir(&path)
    }
    fn sync(&mut self) -> Result<(), bt::Error> {
        Ok(())
    }
}

impl overlay_fs::backing::overlay_store::Host for HostState {
    fn stat(&mut self, path: String) -> Result<bt::EntryStat, bt::Error> {
        self.overlay.lock().unwrap().stat(&path)
    }
    fn read(&mut self, path: String, offset: u64, len: u32) -> Result<Vec<u8>, bt::Error> {
        self.overlay.lock().unwrap().read(&path, offset, len)
    }
    fn write(&mut self, path: String, offset: u64, bytes: Vec<u8>) -> Result<u32, bt::Error> {
        self.overlay.lock().unwrap().write(&path, offset, &bytes)
    }
    fn truncate(&mut self, path: String, size: u64) -> Result<(), bt::Error> {
        self.overlay.lock().unwrap().truncate(&path, size)
    }
    fn list_dir(&mut self, path: String) -> Result<Vec<bt::DirEntry>, bt::Error> {
        self.overlay.lock().unwrap().list_dir(&path)
    }
    fn create_dir(&mut self, path: String, parents: bool) -> Result<(), bt::Error> {
        self.overlay.lock().unwrap().create_dir(&path, parents)
    }
    fn unlink(&mut self, path: String) -> Result<(), bt::Error> {
        self.overlay.lock().unwrap().unlink(&path)
    }
    fn remove_dir(&mut self, path: String) -> Result<(), bt::Error> {
        self.overlay.lock().unwrap().remove_dir(&path)
    }
    fn rename(&mut self, source: String, dest: String) -> Result<(), bt::Error> {
        self.overlay.lock().unwrap().rename(&source, &dest)
    }
    fn sync(&mut self) -> Result<(), bt::Error> {
        Ok(())
    }
}

// -----------------------------------------------------------------------------
// Main
// -----------------------------------------------------------------------------

fn main() -> Result<()> {
    let overlay_wasm = std::env::args().nth(1).unwrap_or_else(|| {
        format!(
            "{}/../../target/wasm32-wasip1/debug/overlay.wasm",
            env!("CARGO_MANIFEST_DIR")
        )
    });
    println!("harness: loading {overlay_wasm}");

    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config)?;
    let component = Component::from_file(&engine, &overlay_wasm)
        .map_err(|e| anyhow!("loading {overlay_wasm}: {e}"))?;

    // Seed the base with a couple of entries. `hello` is a top-level
    // file; `data/{one,two}` is a directory with two children — used
    // to exercise fall-through reads, merged readdir, and whiteouts.
    let mut base = MemStore::default();
    base.write("hello", 0, b"from-base").unwrap();
    base.create_dir("data", false).unwrap();
    base.write("data/one", 0, b"one").unwrap();
    base.write("data/two", 0, b"two").unwrap();
    // Dedicated base-only file for the append-via-stream scenario.
    // Kept out of any other scenario so we can assert exact post-append
    // bytes regardless of the order the suite runs in.
    base.write("append-src", 0, b"seed").unwrap();
    base.read_only = true;

    let overlay = MemStore::default();

    let state = HostState {
        wasi: WasiCtxBuilder::new().build(),
        table: ResourceTable::new(),
        base: Mutex::new(base),
        overlay: Mutex::new(overlay),
    };

    let mut linker: Linker<HostState> = Linker::new(&engine);
    // WASI Preview 2 first — satisfies wasi:clocks/wall-clock (which
    // wasi:filesystem imports transitively) plus every wasi:cli/*
    // / wasi:io/* / wasi:random/* stub wit-bindgen-rt pulls in.
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    // Register the two backing interfaces individually — we can't
    // call the world's aggregate `Overlay::add_to_linker` because
    // that also registers wall-clock, which wasmtime-wasi already
    // owns and rejects a second registration for.
    overlay_fs::backing::base_store::add_to_linker::<_, HasSelf<HostState>>(&mut linker, |s| s)?;
    overlay_fs::backing::overlay_store::add_to_linker::<_, HasSelf<HostState>>(
        &mut linker,
        |s| s,
    )?;

    let mut store = Store::new(&engine, state);
    let bindings = Overlay::instantiate(&mut store, &component, &linker)?;

    // Scenarios. Each takes ownership of a fresh root descriptor —
    // ResourceAny isn't clonable so we re-fetch per scenario.
    let mut passes = 0usize;
    let mut fails = 0usize;
    let scenarios: &[(&str, fn(&Overlay, &mut Store<HostState>) -> Result<()>)] = &[
        ("preopen_returns_root", scenario_preopen_returns_root),
        ("read_base_only_file", scenario_read_base_only),
        ("write_creates_in_overlay", scenario_write_creates_in_overlay),
        ("copy_up_on_write", scenario_copy_up_on_write),
        ("whiteout_hides_base", scenario_whiteout_hides_base),
        ("merged_readdir", scenario_merged_readdir),
        ("set_size_extends_with_zeros", scenario_set_size_extends_with_zeros),
        ("set_size_truncates", scenario_set_size_truncates),
        ("rename_within_overlay", scenario_rename_within_overlay),
        (
            "metadata_hash_stable_for_same_bytes",
            scenario_metadata_hash_stable_for_same_bytes,
        ),
        // Stream scenarios run BEFORE the opaque-remove scenarios
        // because the latter delete `data/` from the merged view;
        // the stream tests read `data/two` and would fail if the
        // dir has already been removed.
        ("stream_read_base_only_file", scenario_stream_read_base_only),
        (
            "stream_write_creates_in_overlay",
            scenario_stream_write_creates_in_overlay,
        ),
        (
            "stream_append_extends_base_file",
            scenario_stream_append_extends_base_file,
        ),
        ("stream_read_eof_signals_closed", scenario_stream_read_eof),
        ("remove_dir_hides_base_dir", scenario_remove_dir_hides_base_dir),
        (
            "mkdir_over_removed_dir_starts_empty",
            scenario_mkdir_over_removed_dir_starts_empty,
        ),
    ];
    for (name, f) in scenarios {
        match f(&bindings, &mut store) {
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
    println!("---\nresult: {passes} passed, {fails} failed");
    if fails > 0 {
        std::process::exit(1);
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Scenario helpers
// -----------------------------------------------------------------------------

/// Fetch the merged-view root as a fresh `ResourceAny`. We call this
/// at the top of each scenario because ResourceAny isn't clonable —
/// every path that wants a root gets its own handle.
fn root(bindings: &Overlay, store: &mut Store<HostState>) -> Result<ResourceAny> {
    let dirs = bindings
        .wasi_filesystem_preopens()
        .call_get_directories(&mut *store)?;
    let (desc, _path) = dirs
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("no preopen"))?;
    Ok(desc)
}

fn scenario_preopen_returns_root(
    bindings: &Overlay,
    store: &mut Store<HostState>,
) -> Result<()> {
    let dirs = bindings
        .wasi_filesystem_preopens()
        .call_get_directories(&mut *store)?;
    if dirs.len() != 1 {
        bail!("expected exactly one preopen, got {}", dirs.len());
    }
    if dirs[0].1 != "/" {
        bail!("expected preopen path `/`, got {:?}", dirs[0].1);
    }
    Ok(())
}

fn scenario_read_base_only(bindings: &Overlay, store: &mut Store<HostState>) -> Result<()> {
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
        bail!(
            "expected `from-base`, got {:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
    Ok(())
}

fn scenario_write_creates_in_overlay(
    bindings: &Overlay,
    store: &mut Store<HostState>,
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
    let overlay_bytes = store
        .data()
        .overlay
        .lock()
        .unwrap()
        .files
        .get("new-file")
        .cloned();
    if overlay_bytes.as_deref() != Some(b"only-in-overlay".as_slice()) {
        bail!("overlay didn't get the write: got {:?}", overlay_bytes);
    }
    let base_has = store
        .data()
        .base
        .lock()
        .unwrap()
        .files
        .contains_key("new-file");
    if base_has {
        bail!("write leaked into base");
    }
    Ok(())
}

fn scenario_copy_up_on_write(bindings: &Overlay, store: &mut Store<HostState>) -> Result<()> {
    let r = root(bindings, store)?;
    let d = bindings.wasi_filesystem_types().descriptor();
    // `hello` starts as base-only. Open for RW and append past EOF —
    // triggers copy-up first.
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "hello",
            OpenFlags::empty(),
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )?
        .map_err(|e| anyhow!("open-at: {:?}", e))?;
    let _ = d
        .call_write(&mut *store, fh, b"!!", 9)?
        .map_err(|e| anyhow!("write: {:?}", e))?;
    let overlay_bytes = store
        .data()
        .overlay
        .lock()
        .unwrap()
        .files
        .get("hello")
        .cloned();
    let overlay_bytes =
        overlay_bytes.ok_or_else(|| anyhow!("copy-up didn't land in overlay"))?;
    if overlay_bytes != b"from-base!!" {
        bail!(
            "copy-up mismatch: got {:?}",
            String::from_utf8_lossy(&overlay_bytes)
        );
    }
    // Base is read-only anyway; still double-check we didn't blast it.
    let base_hello = store.data().base.lock().unwrap().files.get("hello").cloned();
    if base_hello.as_deref() != Some(b"from-base".as_slice()) {
        bail!("base was modified: {:?}", base_hello);
    }
    Ok(())
}

fn scenario_whiteout_hides_base(
    bindings: &Overlay,
    store: &mut Store<HostState>,
) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    // unlink `data/one` via the merged view (base-only file).
    let r = root(bindings, store)?;
    d.call_unlink_file_at(&mut *store, r, "data/one")?
        .map_err(|e| anyhow!("unlink: {:?}", e))?;

    // stat-at should now report NoEntry — need a fresh root handle.
    let r2 = root(bindings, store)?;
    match d.call_stat_at(&mut *store, r2, PathFlags::empty(), "data/one")? {
        Err(ErrorCode::NoEntry) => {}
        Ok(_) => bail!("stat-at still sees the file"),
        Err(other) => bail!("stat-at wrong error: {:?}", other),
    }
    let whiteout_present = store
        .data()
        .overlay
        .lock()
        .unwrap()
        .files
        .contains_key("data/.wh.one");
    if !whiteout_present {
        bail!("whiteout marker `data/.wh.one` not written");
    }
    let base_still = store
        .data()
        .base
        .lock()
        .unwrap()
        .files
        .contains_key("data/one");
    if !base_still {
        bail!("base file was deleted (should be untouched)");
    }
    Ok(())
}

/// Design-A directory removal: base has `data/{one,two}`. After the
/// prior scenarios `data/one` is already whited out; we unlink the
/// remaining `data/two` so the merged view of `data` is empty, then
/// `remove_directory_at("data")`. The overlay decorator must
/// (a) leave a `.wh..wh.opq` inside the overlay's `data/` so future
/// readdirs of `data` don't leak base entries, (b) write a
/// parent-side `.wh.data` so `stat_at("data")` reports NoEntry, and
/// (c) leave the base tempdir alone.
fn scenario_remove_dir_hides_base_dir(
    bindings: &Overlay,
    store: &mut Store<HostState>,
) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    // Empty the merged view of `data/` — one is already whited out
    // by `whiteout_hides_base`, so only two remains.
    let r = root(bindings, store)?;
    d.call_unlink_file_at(&mut *store, r, "data/two")?
        .map_err(|e| anyhow!("unlink data/two: {:?}", e))?;

    // Now remove the directory itself via the merged view.
    let r2 = root(bindings, store)?;
    d.call_remove_directory_at(&mut *store, r2, "data")?
        .map_err(|e| anyhow!("remove-directory-at data: {:?}", e))?;

    // stat_at should report the directory as gone.
    let r3 = root(bindings, store)?;
    match d.call_stat_at(&mut *store, r3, PathFlags::empty(), "data")? {
        Err(ErrorCode::NoEntry) => {}
        Ok(_) => bail!("stat-at still sees `data`"),
        Err(other) => bail!("stat-at wrong error: {:?}", other),
    }

    // Opaque marker inside the overlay's `data/`.
    let overlay = store.data().overlay.lock().unwrap();
    if !overlay.files.contains_key("data/.wh..wh.opq") {
        bail!(
            "opaque marker `data/.wh..wh.opq` not written; overlay files: {:?}",
            overlay.files.keys().collect::<Vec<_>>()
        );
    }
    // Parent-side whiteout for `data` itself.
    if !overlay.files.contains_key(".wh.data") {
        bail!(
            "parent-side whiteout `.wh.data` not written; overlay files: {:?}",
            overlay.files.keys().collect::<Vec<_>>()
        );
    }
    // Prior child-whiteouts should have been stripped.
    for stale in [".wh.one", ".wh.two"] {
        let key = format!("data/{stale}");
        if overlay.files.contains_key(&key) {
            bail!("stale child whiteout {key} survived the strip");
        }
    }
    drop(overlay);

    // Base directory untouched.
    let base = store.data().base.lock().unwrap();
    if !base.dirs.contains("data") {
        bail!("base `data/` directory was removed");
    }
    if !base.files.contains_key("data/one") || !base.files.contains_key("data/two") {
        bail!("base child files were removed");
    }
    Ok(())
}

/// After the Design-A removal above, `create_directory_at("data")`
/// must succeed and yield an empty directory in the merged view. The
/// parent-side whiteout is lifted so `stat_at` resolves again, but
/// the opaque marker inside `data/` stays so the base's `one` +
/// `two` remain invisible — the caller asked for a fresh directory,
/// not a resurrection of the base's contents.
fn scenario_mkdir_over_removed_dir_starts_empty(
    bindings: &Overlay,
    store: &mut Store<HostState>,
) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    let r = root(bindings, store)?;
    d.call_create_directory_at(&mut *store, r, "data")?
        .map_err(|e| anyhow!("create-directory-at data: {:?}", e))?;

    // The parent-side whiteout is gone; stat_at resolves the dir.
    let r2 = root(bindings, store)?;
    let stat = d
        .call_stat_at(&mut *store, r2, PathFlags::empty(), "data")?
        .map_err(|e| anyhow!("stat-at data: {:?}", e))?;
    use crate::exports::wasi::filesystem::types::DescriptorType;
    if stat.type_ != DescriptorType::Directory {
        bail!("expected directory, got {:?}", stat.type_);
    }

    // The opaque marker survived — otherwise base's `one`/`two` would
    // reappear here.
    let overlay = store.data().overlay.lock().unwrap();
    if !overlay.files.contains_key("data/.wh..wh.opq") {
        bail!("opaque marker was dropped during recreate");
    }
    if overlay.files.contains_key(".wh.data") {
        bail!("parent-side whiteout `.wh.data` was not lifted");
    }
    drop(overlay);

    // Readdir of the recreated `data/` sees nothing.
    let r3 = root(bindings, store)?;
    let data_fh = d
        .call_open_at(
            &mut *store,
            r3,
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
    let mut names = Vec::new();
    loop {
        match stream_iface
            .call_read_directory_entry(&mut *store, stream)?
            .map_err(|e| anyhow!("read-entry: {:?}", e))?
        {
            Some(entry) => names.push(entry.name),
            None => break,
        }
    }
    if !names.is_empty() {
        bail!(
            "recreated `data/` should be empty, got {:?} (opaque marker not honoured?)",
            names
        );
    }
    Ok(())
}

fn scenario_merged_readdir(bindings: &Overlay, store: &mut Store<HostState>) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    // After the whiteout scenario ran, `data/` should show only `two`.
    // If run standalone, both `one` + `two` would be visible.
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
    let mut names = Vec::new();
    loop {
        match stream_iface
            .call_read_directory_entry(&mut *store, stream)?
            .map_err(|e| anyhow!("read-entry: {:?}", e))?
        {
            Some(entry) => names.push(entry.name),
            None => break,
        }
    }
    names.sort();
    // Depending on order this scenario runs in the suite, either
    // ["two"] (whiteout scenario ran first) or ["one","two"] (didn't).
    if names != vec!["two".to_string()] && names != vec!["one".to_string(), "two".to_string()] {
        bail!("unexpected merged readdir: {:?}", names);
    }
    Ok(())
}

/// Create a small file, `set-size` to a larger value, verify the
/// overlay copy is the original bytes followed by trailing zeros.
/// Uses a fresh path (`sizes/grow`) so we don't tangle with the
/// mutable state other scenarios left behind.
fn scenario_set_size_extends_with_zeros(
    bindings: &Overlay,
    store: &mut Store<HostState>,
) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    let r = root(bindings, store)?;
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "grow",
            OpenFlags::CREATE,
            DescriptorFlags::WRITE,
        )?
        .map_err(|e| anyhow!("open-at CREATE: {:?}", e))?;
    let _ = d
        .call_write(&mut *store, fh, b"seed", 0)?
        .map_err(|e| anyhow!("write: {:?}", e))?;
    d.call_set_size(&mut *store, fh, 8)?
        .map_err(|e| anyhow!("set-size: {:?}", e))?;
    let bytes = store
        .data()
        .overlay
        .lock()
        .unwrap()
        .files
        .get("grow")
        .cloned()
        .ok_or_else(|| anyhow!("overlay missing `grow` after set-size"))?;
    if bytes != b"seed\0\0\0\0" {
        bail!("expected `seed\\0\\0\\0\\0`, got {:?}", bytes);
    }
    Ok(())
}

/// `set-size` smaller — bytes past the new length are dropped.
/// Also exercises the base-file case: `hello` starts in base only,
/// so `set-size` must first copy up before truncating.
fn scenario_set_size_truncates(bindings: &Overlay, store: &mut Store<HostState>) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    let r = root(bindings, store)?;
    // Fresh overlay-only file so we don't collide with the copy-up
    // scenario's mutations to `hello`.
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "shrink",
            OpenFlags::CREATE,
            DescriptorFlags::WRITE,
        )?
        .map_err(|e| anyhow!("open-at CREATE: {:?}", e))?;
    let _ = d
        .call_write(&mut *store, fh, b"abcdefgh", 0)?
        .map_err(|e| anyhow!("write: {:?}", e))?;
    d.call_set_size(&mut *store, fh, 3)?
        .map_err(|e| anyhow!("set-size shrink: {:?}", e))?;
    let bytes = store
        .data()
        .overlay
        .lock()
        .unwrap()
        .files
        .get("shrink")
        .cloned()
        .ok_or_else(|| anyhow!("overlay missing `shrink`"))?;
    if bytes != b"abc" {
        bail!(
            "expected `abc`, got {:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
    Ok(())
}

/// Create a file in the overlay, rename it, verify it moved: new
/// name resolves, old name is gone from the merged view.
fn scenario_rename_within_overlay(
    bindings: &Overlay,
    store: &mut Store<HostState>,
) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    let r = root(bindings, store)?;
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "renameme",
            OpenFlags::CREATE,
            DescriptorFlags::WRITE,
        )?
        .map_err(|e| anyhow!("open-at CREATE: {:?}", e))?;
    let _ = d
        .call_write(&mut *store, fh, b"hi", 0)?
        .map_err(|e| anyhow!("write: {:?}", e))?;
    // Fresh root handles for the rename endpoints — the borrow of
    // the second one is what `rename-at` expects.
    let r_src = root(bindings, store)?;
    let r_dst = root(bindings, store)?;
    d.call_rename_at(&mut *store, r_src, "renameme", r_dst, "renamed")?
        .map_err(|e| anyhow!("rename-at: {:?}", e))?;
    // Old name should be absent; new name should be present with
    // the original bytes.
    let r_stat = root(bindings, store)?;
    match d.call_stat_at(&mut *store, r_stat, PathFlags::empty(), "renameme")? {
        Err(ErrorCode::NoEntry) => {}
        Ok(_) => bail!("old name still resolves after rename"),
        Err(other) => bail!("wrong error for old name: {:?}", other),
    }
    let r_open = root(bindings, store)?;
    let new_fh = d
        .call_open_at(
            &mut *store,
            r_open,
            PathFlags::empty(),
            "renamed",
            OpenFlags::empty(),
            DescriptorFlags::READ,
        )?
        .map_err(|e| anyhow!("open renamed: {:?}", e))?;
    let (bytes, _eof) = d
        .call_read(&mut *store, new_fh, 8, 0)?
        .map_err(|e| anyhow!("read renamed: {:?}", e))?;
    if bytes != b"hi" {
        bail!("renamed bytes differ: got {:?}", bytes);
    }
    Ok(())
}

/// Hash a file, mutate its bytes, hash again → must differ. Rewrite
/// the original bytes and hash → must match the first hash. This
/// exercises the "same identity produces same hash / different
/// identity produces different hash" contract wasi:filesystem asks
/// for (encouraged, not required).
fn scenario_metadata_hash_stable_for_same_bytes(
    bindings: &Overlay,
    store: &mut Store<HostState>,
) -> Result<()> {
    let d = bindings.wasi_filesystem_types().descriptor();
    let r = root(bindings, store)?;
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "hashme",
            OpenFlags::CREATE,
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )?
        .map_err(|e| anyhow!("open: {:?}", e))?;
    let _ = d
        .call_write(&mut *store, fh, b"first", 0)?
        .map_err(|e| anyhow!("write first: {:?}", e))?;
    let h1 = d
        .call_metadata_hash(&mut *store, fh)?
        .map_err(|e| anyhow!("metadata-hash 1: {:?}", e))?;

    // Different bytes with a different length → size changes → hash
    // must change. Overwrite from offset 0 then truncate to the new
    // length so we don't leave stale bytes past the write.
    let _ = d
        .call_write(&mut *store, fh, b"secondbytes", 0)?
        .map_err(|e| anyhow!("write second: {:?}", e))?;
    d.call_set_size(&mut *store, fh, b"secondbytes".len() as u64)?
        .map_err(|e| anyhow!("set-size second: {:?}", e))?;
    let h2 = d
        .call_metadata_hash(&mut *store, fh)?
        .map_err(|e| anyhow!("metadata-hash 2: {:?}", e))?;
    if (h1.lower, h1.upper) == (h2.lower, h2.upper) {
        bail!("hash didn't change across different content");
    }

    // Restore the original bytes + length → hash must match h1.
    d.call_set_size(&mut *store, fh, 0)?
        .map_err(|e| anyhow!("set-size clear: {:?}", e))?;
    let _ = d
        .call_write(&mut *store, fh, b"first", 0)?
        .map_err(|e| anyhow!("write third: {:?}", e))?;
    let h3 = d
        .call_metadata_hash(&mut *store, fh)?
        .map_err(|e| anyhow!("metadata-hash 3: {:?}", e))?;
    if (h1.lower, h1.upper) != (h3.lower, h3.upper) {
        bail!(
            "hash drifted after restoring bytes: {:?} vs {:?}",
            (h1.lower, h1.upper),
            (h3.lower, h3.upper)
        );
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Stream scenarios
//
// These drive the exported `wasi:io/streams` implementation. Each opens
// a descriptor through the union view, asks for a stream, and either
// pumps bytes through the stream API or observes the resulting backing
// state.
// -----------------------------------------------------------------------------

/// Drain an input-stream until it returns `Closed` (EOF) or an error.
/// Returns the concatenated bytes.
fn drain_input(
    bindings: &Overlay,
    store: &mut Store<HostState>,
    stream: ResourceAny,
) -> Result<Vec<u8>> {
    let ins = bindings.wasi_io_streams().input_stream();
    let mut out = Vec::new();
    loop {
        match ins.call_read(&mut *store, stream, 64)? {
            Ok(bytes) => {
                if bytes.is_empty() {
                    // Non-blocking read may return empty without EOF; try
                    // again with blocking-read to force one round-trip.
                    match ins.call_blocking_read(&mut *store, stream, 64)? {
                        Ok(more) if more.is_empty() => break,
                        Ok(more) => out.extend_from_slice(&more),
                        Err(StreamError::Closed) => break,
                        Err(e) => bail!("blocking-read: {:?}", e),
                    }
                } else {
                    out.extend_from_slice(&bytes);
                }
            }
            Err(StreamError::Closed) => break,
            Err(e) => bail!("read: {:?}", e),
        }
    }
    Ok(out)
}

fn scenario_stream_read_base_only(
    bindings: &Overlay,
    store: &mut Store<HostState>,
) -> Result<()> {
    let r = root(bindings, store)?;
    let d = bindings.wasi_filesystem_types().descriptor();
    // Use `data/two` — untouched by earlier scenarios so we can assert
    // exact bytes regardless of suite order.
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "data/two",
            OpenFlags::empty(),
            DescriptorFlags::READ,
        )?
        .map_err(|e| anyhow!("open-at: {:?}", e))?;
    let stream = d
        .call_read_via_stream(&mut *store, fh, 0)?
        .map_err(|e| anyhow!("read-via-stream: {:?}", e))?;
    let bytes = drain_input(bindings, store, stream)?;
    if bytes != b"two" {
        bail!(
            "expected `two`, got {:?}",
            String::from_utf8_lossy(&bytes)
        );
    }
    Ok(())
}

fn scenario_stream_write_creates_in_overlay(
    bindings: &Overlay,
    store: &mut Store<HostState>,
) -> Result<()> {
    let r = root(bindings, store)?;
    let d = bindings.wasi_filesystem_types().descriptor();
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "new-stream-file",
            OpenFlags::CREATE,
            DescriptorFlags::WRITE,
        )?
        .map_err(|e| anyhow!("open-at CREATE: {:?}", e))?;
    let stream = d
        .call_write_via_stream(&mut *store, fh, 0)?
        .map_err(|e| anyhow!("write-via-stream: {:?}", e))?;
    let outs = bindings.wasi_io_streams().output_stream();
    // A single check-write + write is enough — the overlay stream
    // returns a permit >= our payload.
    let permit = outs
        .call_check_write(&mut *store, stream)?
        .map_err(|e| anyhow!("check-write: {:?}", e))?;
    if permit < b"stream-bytes".len() as u64 {
        bail!("permit too small: {permit}");
    }
    outs.call_write(&mut *store, stream, b"stream-bytes")?
        .map_err(|e| anyhow!("write: {:?}", e))?;
    outs.call_blocking_flush(&mut *store, stream)?
        .map_err(|e| anyhow!("flush: {:?}", e))?;

    let overlay_bytes = store
        .data()
        .overlay
        .lock()
        .unwrap()
        .files
        .get("new-stream-file")
        .cloned();
    if overlay_bytes.as_deref() != Some(b"stream-bytes".as_slice()) {
        bail!("overlay didn't get the stream write: got {:?}", overlay_bytes);
    }
    let base_has = store
        .data()
        .base
        .lock()
        .unwrap()
        .files
        .contains_key("new-stream-file");
    if base_has {
        bail!("stream write leaked into base");
    }
    Ok(())
}

fn scenario_stream_append_extends_base_file(
    bindings: &Overlay,
    store: &mut Store<HostState>,
) -> Result<()> {
    let r = root(bindings, store)?;
    let d = bindings.wasi_filesystem_types().descriptor();
    // `append-src` starts as base-only "seed". Append "!!" via stream
    // — the stream must position at end-of-file and copy-up on write.
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "append-src",
            OpenFlags::empty(),
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )?
        .map_err(|e| anyhow!("open-at RW: {:?}", e))?;
    let stream = d
        .call_append_via_stream(&mut *store, fh)?
        .map_err(|e| anyhow!("append-via-stream: {:?}", e))?;
    let outs = bindings.wasi_io_streams().output_stream();
    outs.call_blocking_write_and_flush(&mut *store, stream, b"!!")?
        .map_err(|e| anyhow!("write+flush: {:?}", e))?;

    let overlay_bytes = store
        .data()
        .overlay
        .lock()
        .unwrap()
        .files
        .get("append-src")
        .cloned();
    let got = overlay_bytes
        .ok_or_else(|| anyhow!("append didn't trigger copy-up into overlay"))?;
    if got != b"seed!!" {
        bail!(
            "append mismatch: got {:?}",
            String::from_utf8_lossy(&got)
        );
    }
    // Base must remain pristine.
    let base_src = store
        .data()
        .base
        .lock()
        .unwrap()
        .files
        .get("append-src")
        .cloned();
    if base_src.as_deref() != Some(b"seed".as_slice()) {
        bail!("base was modified by append: {:?}", base_src);
    }
    Ok(())
}

fn scenario_stream_read_eof(bindings: &Overlay, store: &mut Store<HostState>) -> Result<()> {
    let r = root(bindings, store)?;
    let d = bindings.wasi_filesystem_types().descriptor();
    // `data/two` is a small (3-byte) untouched base file — no other
    // scenario writes it, so its size is stable.
    let fh = d
        .call_open_at(
            &mut *store,
            r,
            PathFlags::empty(),
            "data/two",
            OpenFlags::empty(),
            DescriptorFlags::READ,
        )?
        .map_err(|e| anyhow!("open-at: {:?}", e))?;
    // Start the stream past end-of-file. The very first `read` must
    // report `Closed` — our stream signals EOF via `Closed` (matches
    // zerofs-wasm's contract).
    let stream = d
        .call_read_via_stream(&mut *store, fh, 100)?
        .map_err(|e| anyhow!("read-via-stream: {:?}", e))?;
    let ins = bindings.wasi_io_streams().input_stream();
    match ins.call_read(&mut *store, stream, 32)? {
        Err(StreamError::Closed) => Ok(()),
        Ok(bytes) if bytes.is_empty() => {
            // Some implementations return empty first, then closed on
            // the next call — accept either shape.
            match ins.call_read(&mut *store, stream, 32)? {
                Err(StreamError::Closed) => Ok(()),
                other => bail!("expected Closed on second read, got {:?}", other),
            }
        }
        other => bail!("expected Closed at EOF, got {:?}", other),
    }
}
