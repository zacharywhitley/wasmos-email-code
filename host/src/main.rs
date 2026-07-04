// M2b host: implements the `object-store` import with an in-memory backend and
// drives the ZeroFS component's `run-selftest`. This proves the filesystem
// round-trip goes through the host (via the WIT import), not an in-guest store.
// A real deployment swaps the in-memory backend for S3 (e.g. via s3-wasm).

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Engine, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

wasmtime::component::bindgen!({
    path: "../guest/wit",
    world: "zerofs-component",
    // wasmtime-wasi's reused bindings (io::poll) require the store data to be Send.
    require_store_data_send: true,
    // Reuse wasmtime-wasi's types for the imported wasi interfaces so their
    // resource types (streams, etc.) match what add_to_linker_sync provides;
    // otherwise the wasi:filesystem export's stream references mismatch.
    with: {
        "wasi:io/error": wasmtime_wasi::p2::bindings::io::error,
        "wasi:io/poll": wasmtime_wasi::p2::bindings::io::poll,
        "wasi:io/streams": wasmtime_wasi::p2::bindings::io::streams,
        "wasi:clocks/wall-clock": wasmtime_wasi::p2::bindings::clocks::wall_clock,
    },
});

use zerofs::component::object_store::{
    Host as ObjectStoreHost, ObjectMeta, PutMode, PutResult, StoreError,
};

/// Per-store host state: WASI + an in-memory object store (path -> bytes).
struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    objects: HashMap<String, Vec<u8>>,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

fn meta(location: &str, size: usize) -> ObjectMeta {
    ObjectMeta {
        location: location.to_string(),
        size: size as u64,
        last_modified_ns: 0,
        e_tag: None,
        version: None,
    }
}

// Implement the `object-store` import. Methods return `wasmtime::Result<WitResult>`:
// the outer Result is for traps, the inner is the WIT `result<_, store-error>`.
impl ObjectStoreHost for HostState {
    fn get(&mut self, path: String) -> Result<Vec<u8>, StoreError> {
        self.objects
            .get(&path)
            .cloned()
            .ok_or(StoreError::NotFound(path))
    }

    fn get_range(&mut self, path: String, offset: u64, length: u64) -> Result<Vec<u8>, StoreError> {
        let data = self
            .objects
            .get(&path)
            .ok_or_else(|| StoreError::NotFound(path.clone()))?;
        let start = offset as usize;
        if start > data.len() {
            return Err(StoreError::Other(format!(
                "range start {start} past object size {}",
                data.len()
            )));
        }
        let end = (offset + length) as usize;
        Ok(data[start..end.min(data.len())].to_vec())
    }

    fn head(&mut self, path: String) -> Result<ObjectMeta, StoreError> {
        match self.objects.get(&path) {
            Some(d) => Ok(meta(&path, d.len())),
            None => Err(StoreError::NotFound(path)),
        }
    }

    fn put(&mut self, path: String, data: Vec<u8>, mode: PutMode) -> Result<PutResult, StoreError> {
        if matches!(mode, PutMode::Create) && self.objects.contains_key(&path) {
            return Err(StoreError::AlreadyExists(path));
        }
        self.objects.insert(path, data);
        Ok(PutResult {
            e_tag: None,
            version: None,
        })
    }

    fn delete(&mut self, path: String) -> Result<(), StoreError> {
        self.objects.remove(&path);
        Ok(())
    }

    fn list_objects(&mut self, prefix: Option<String>) -> Result<Vec<ObjectMeta>, StoreError> {
        let prefix = prefix.unwrap_or_default();
        Ok(self
            .objects
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix))
            .map(|(k, v)| meta(k, v.len()))
            .collect())
    }

    fn copy(&mut self, source: String, dest: String) -> Result<(), StoreError> {
        let data = self
            .objects
            .get(&source)
            .cloned()
            .ok_or(StoreError::NotFound(source))?;
        self.objects.insert(dest, data);
        Ok(())
    }

    fn copy_if_not_exists(&mut self, source: String, dest: String) -> Result<(), StoreError> {
        if self.objects.contains_key(&dest) {
            return Err(StoreError::AlreadyExists(dest));
        }
        let data = self
            .objects
            .get(&source)
            .cloned()
            .ok_or(StoreError::NotFound(source))?;
        self.objects.insert(dest, data);
        Ok(())
    }
}

fn main() -> Result<()> {
    let wasm_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/wasm32-wasip1/debug/guest.wasm"));

    let engine = Engine::default();
    let component = Component::from_file(&engine, &wasm_path)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {}", wasm_path.display()))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
        .map_err(anyhow::Error::from)
        .context("adding wasi to linker")?;
    // Only the object-store import is host-provided; wasi:io/clocks (pulled in by
    // the wasi:filesystem export's signatures) come from wasmtime-wasi above.
    zerofs::component::object_store::add_to_linker::<_, HasSelf<HostState>>(&mut linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("adding object-store import to linker")?;

    let state = HostState {
        wasi: WasiCtxBuilder::new()
            .inherit_stdout()
            .inherit_stderr()
            .build(),
        table: ResourceTable::new(),
        objects: HashMap::new(),
    };
    let mut store = Store::new(&engine, state);

    let bindings = ZerofsComponent::instantiate(&mut store, &component, &linker)
        .map_err(anyhow::Error::from)
        .context("instantiating component")?;

    println!(
        "[host] {}",
        bindings
            .call_version(&mut store)
            .map_err(anyhow::Error::from)?
    );

    // Drive the stateful, path-based API across SEPARATE export calls. Each call
    // is an independent invocation of the component; persistence across them
    // proves the mounted ZeroFS (and its host-backed object store) is durable.
    guest(bindings.call_mount(&mut store), "mount")?;
    guest(
        bindings.call_make_dir(&mut store, "/docs"),
        "make-dir /docs",
    )?;
    let payload = b"persisted across separate component calls".to_vec();
    guest(
        bindings.call_write_file(&mut store, "/docs/readme.txt", &payload),
        "write-file /docs/readme.txt",
    )?;

    // A distinct call reads it back — the write is not in this invocation's stack.
    let got = guest(
        bindings.call_read_file(&mut store, "/docs/readme.txt"),
        "read-file /docs/readme.txt",
    )?;
    anyhow::ensure!(got == payload, "read-back mismatch");

    let root = guest(bindings.call_list_dir(&mut store, "/"), "list-dir /")?;
    let docs = guest(
        bindings.call_list_dir(&mut store, "/docs"),
        "list-dir /docs",
    )?;

    println!(
        "[host] read back {} bytes: {:?}",
        got.len(),
        String::from_utf8_lossy(&got)
    );
    println!("[host] list / -> {root:?}");
    println!("[host] list /docs -> {docs:?}");
    // --- Exercise the EXPORTED wasi:filesystem interface directly (the WasmMachine
    // path): get the preopened root, then open-at/write/read through descriptors. ---
    use exports::wasi::filesystem::types::{DescriptorFlags, OpenFlags, PathFlags};
    let dirs = bindings
        .wasi_filesystem_preopens()
        .call_get_directories(&mut store)
        .map_err(anyhow::Error::from)?;
    let (root, root_name) = dirs.into_iter().next().context("no preopened directory")?;
    println!("[host] wasi:filesystem preopen root = {root_name:?}");

    let types = bindings.wasi_filesystem_types();
    let desc = types.descriptor();
    let fd = desc
        .call_open_at(
            &mut store,
            root,
            PathFlags::empty(),
            "wasi-hello.txt",
            OpenFlags::CREATE,
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("wasi open-at: {e:?}"))?;
    let msg = b"hello via the exported wasi:filesystem".to_vec();
    let n = desc
        .call_write(&mut store, fd, &msg, 0)
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("wasi write: {e:?}"))?;
    let (data, _eof) = desc
        .call_read(&mut store, fd, 4096, 0)
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("wasi read: {e:?}"))?;
    anyhow::ensure!(data == msg, "wasi:filesystem read-back mismatch");
    println!(
        "[host] wasi:filesystem wrote {n} bytes, read back {:?}",
        String::from_utf8_lossy(&data)
    );

    // --- Exercise the *-via-stream path (what std::fs uses). The component
    // EXPORTS wasi:io/streams and returns guest-owned input/output streams from
    // read-via-stream / write-via-stream; we drive those exported stream methods
    // directly to prove a byte round-trip through ZeroFS-backed streams. ---
    let io_streams = bindings.wasi_io_streams();

    let sfd = desc
        .call_open_at(
            &mut store,
            root,
            PathFlags::empty(),
            "wasi-stream.txt",
            OpenFlags::CREATE,
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("wasi open-at (stream): {e:?}"))?;

    // write-via-stream at offset 0, then write + flush the payload.
    let out = desc
        .call_write_via_stream(&mut store, sfd, 0)
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("write-via-stream: {e:?}"))?;
    let stream_msg = b"round-tripped through exported wasi:io streams".to_vec();
    io_streams
        .output_stream()
        .call_blocking_write_and_flush(&mut store, out, &stream_msg)
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("output-stream write: {e:?}"))?;

    // read-via-stream from offset 0, draining until the stream reports closed.
    let inp = desc
        .call_read_via_stream(&mut store, sfd, 0)
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("read-via-stream: {e:?}"))?;
    let mut got_stream = Vec::new();
    loop {
        match io_streams
            .input_stream()
            .call_blocking_read(&mut store, inp, 4096)
            .map_err(anyhow::Error::from)?
        {
            Ok(chunk) => {
                if chunk.is_empty() {
                    break;
                }
                got_stream.extend_from_slice(&chunk);
            }
            Err(_closed_or_err) => break,
        }
    }
    anyhow::ensure!(
        got_stream == stream_msg,
        "stream round-trip mismatch: got {:?}",
        String::from_utf8_lossy(&got_stream)
    );
    println!(
        "[host] wasi:io streams wrote {} bytes, read back {:?}",
        stream_msg.len(),
        String::from_utf8_lossy(&got_stream)
    );

    println!(
        "[host] object store now holds {} objects (slatedb + segments)",
        store.data().objects.len()
    );
    println!("[host] OK: stateful FS + exported wasi:filesystem both work, backed by ZeroFS");
    Ok(())
}

/// Unwrap a guest export result: outer is a trap, inner is the WIT `result<_, string>`.
fn guest<T>(r: wasmtime::Result<Result<T, String>>, ctx: &str) -> Result<T> {
    r.map_err(anyhow::Error::from)
        .with_context(|| ctx.to_string())?
        .map_err(|e| anyhow::anyhow!("{ctx}: {e}"))
}
