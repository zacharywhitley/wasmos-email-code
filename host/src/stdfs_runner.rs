// Runs a `wasi:cli/run` command component that has been composed (via `wac`)
// onto the ZeroFS component. That is: a real Rust `std::fs` program whose
// filesystem is backed by ZeroFS, which is in turn backed by this host's native
// object store (in-memory by default, S3 when env-configured).
//
// The composed component still imports `zerofs:component/object-store` (ZeroFS's
// backing store) plus the usual host WASI. This runner satisfies the object
// store with the native `object_store` crate (same as `host`/`e2e`) and satisfies
// WASI with wasmtime-wasi, then calls the exported `wasi:cli/run`.
//
// Usage:
//   host/stdfs_runner <composed.wasm>
//
// After the guest exits, this runner also mounts the SAME object store through a
// second, plain ZeroFS component instance to independently verify the bytes the
// std::fs program wrote actually landed in ZeroFS (defense against the program
// having merely round-tripped through its own memory).

use std::sync::Arc;

use anyhow::{Context, Result};
use futures::StreamExt;
use object_store::path::Path as OsPath;
use object_store::{CopyMode, CopyOptions, GetOptions, GetRange, ObjectStore, PutPayload};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::p2::bindings::Command;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// Bind only the object-store import from the ZeroFS world; WASI comes from
// wasmtime-wasi and `wasi:cli/run` is driven via the prebuilt `Command` world.
wasmtime::component::bindgen!({
    path: "../guest/wit",
    world: "zerofs-component",
    imports: { default: async },
    exports: { default: async },
    require_store_data_send: true,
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

struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    store: Arc<dyn ObjectStore>,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

fn oe(e: object_store::Error) -> StoreError {
    match e {
        object_store::Error::NotFound { path, .. } => StoreError::NotFound(path),
        object_store::Error::AlreadyExists { path, .. } => StoreError::AlreadyExists(path),
        object_store::Error::Precondition { path, .. } => StoreError::PreconditionFailed(path),
        object_store::Error::NotModified { path, .. } => StoreError::NotModified(path),
        other => StoreError::Other(other.to_string()),
    }
}

fn to_meta(m: object_store::ObjectMeta) -> ObjectMeta {
    ObjectMeta {
        location: m.location.to_string(),
        size: m.size,
        last_modified_ns: m.last_modified.timestamp_nanos_opt().unwrap_or(0),
        e_tag: m.e_tag,
        version: m.version,
    }
}

impl ObjectStoreHost for HostState {
    async fn get(&mut self, path: String) -> Result<Vec<u8>, StoreError> {
        let store = self.store.clone();
        let r = store
            .get_opts(&OsPath::from(path), GetOptions::default())
            .await
            .map_err(oe)?;
        Ok(r.bytes().await.map_err(oe)?.to_vec())
    }

    async fn get_range(
        &mut self,
        path: String,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, StoreError> {
        let store = self.store.clone();
        let opts = GetOptions {
            range: Some(GetRange::Bounded(offset..offset + length)),
            ..Default::default()
        };
        let r = store
            .get_opts(&OsPath::from(path), opts)
            .await
            .map_err(oe)?;
        Ok(r.bytes().await.map_err(oe)?.to_vec())
    }

    async fn head(&mut self, path: String) -> Result<ObjectMeta, StoreError> {
        let store = self.store.clone();
        let opts = GetOptions {
            head: true,
            ..Default::default()
        };
        let r = store
            .get_opts(&OsPath::from(path), opts)
            .await
            .map_err(oe)?;
        Ok(to_meta(r.meta))
    }

    async fn put(
        &mut self,
        path: String,
        data: Vec<u8>,
        mode: PutMode,
    ) -> Result<PutResult, StoreError> {
        use object_store::{PutMode as OsMode, PutOptions, UpdateVersion};
        let os_mode = match mode {
            PutMode::Overwrite => OsMode::Overwrite,
            PutMode::Create => OsMode::Create,
            PutMode::Update(p) => OsMode::Update(UpdateVersion {
                e_tag: p.e_tag,
                version: p.version,
            }),
        };
        let opts = PutOptions {
            mode: os_mode,
            ..Default::default()
        };
        let store = self.store.clone();
        let r = store
            .put_opts(&OsPath::from(path), PutPayload::from(data), opts)
            .await
            .map_err(oe)?;
        Ok(PutResult {
            e_tag: r.e_tag,
            version: r.version,
        })
    }

    async fn delete(&mut self, path: String) -> Result<(), StoreError> {
        let store = self.store.clone();
        let p = OsPath::from(path);
        let mut s = store.delete_stream(futures::stream::once(async move { Ok(p) }).boxed());
        match s.next().await {
            None | Some(Ok(_)) | Some(Err(object_store::Error::NotFound { .. })) => Ok(()),
            Some(Err(e)) => Err(oe(e)),
        }
    }

    async fn list_objects(
        &mut self,
        prefix: Option<String>,
    ) -> Result<Vec<ObjectMeta>, StoreError> {
        let store = self.store.clone();
        let prefix = prefix.map(OsPath::from);
        let mut stream = store.list(prefix.as_ref());
        let mut out = Vec::new();
        while let Some(m) = stream.next().await {
            out.push(to_meta(m.map_err(oe)?));
        }
        Ok(out)
    }

    async fn copy(&mut self, source: String, dest: String) -> Result<(), StoreError> {
        let store = self.store.clone();
        store
            .copy_opts(
                &OsPath::from(source),
                &OsPath::from(dest),
                CopyOptions::default(),
            )
            .await
            .map_err(oe)
    }

    async fn copy_if_not_exists(&mut self, source: String, dest: String) -> Result<(), StoreError> {
        let store = self.store.clone();
        let opts = CopyOptions {
            mode: CopyMode::Create,
            ..Default::default()
        };
        store
            .copy_opts(&OsPath::from(source), &OsPath::from(dest), opts)
            .await
            .map_err(oe)
    }
}

fn make_store() -> Result<(Arc<dyn ObjectStore>, String)> {
    if let Ok(bucket) = std::env::var("ZEROFS_S3_BUCKET") {
        let mut b = object_store::aws::AmazonS3Builder::new()
            .with_bucket_name(&bucket)
            .with_virtual_hosted_style_request(false);
        if let Ok(ep) = std::env::var("ZEROFS_S3_ENDPOINT") {
            b = b.with_endpoint(ep).with_allow_http(true);
        }
        if let Ok(r) = std::env::var("ZEROFS_S3_REGION") {
            b = b.with_region(r);
        }
        if let Ok(k) = std::env::var("AWS_ACCESS_KEY_ID") {
            b = b.with_access_key_id(k);
        }
        if let Ok(s) = std::env::var("AWS_SECRET_ACCESS_KEY") {
            b = b.with_secret_access_key(s);
        }
        Ok((Arc::new(b.build()?), format!("S3 bucket {bucket:?}")))
    } else {
        Ok((
            Arc::new(object_store::memory::InMemory::new()),
            "in-memory".to_string(),
        ))
    }
}

fn new_state(store: Arc<dyn ObjectStore>) -> HostState {
    HostState {
        wasi: WasiCtxBuilder::new()
            .inherit_stdout()
            .inherit_stderr()
            .inherit_stdin()
            .inherit_env()
            .args(&["stdfs-consumer"])
            .build(),
        table: ResourceTable::new(),
        store,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let wasm_path = std::env::args()
        .nth(1)
        .context("usage: stdfs_runner <composed.wasm>")?;

    let mut config = Config::new();
    config.async_support(true);
    let engine = Engine::new(&config)?;
    let component = Component::from_file(&engine, &wasm_path)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading composed component from {wasm_path}"))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .map_err(anyhow::Error::from)
        .context("adding wasi to linker")?;
    zerofs::component::object_store::add_to_linker::<_, HasSelf<HostState>>(&mut linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("adding object-store import")?;

    let (store, backend) = make_store()?;
    println!("[stdfs_runner] object-store backend: {backend}");

    // 1) Run the composed std::fs command component through wasi:cli/run.
    let mut store_cell = Store::new(&engine, new_state(store.clone()));
    let command = Command::instantiate_async(&mut store_cell, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating composed command component")?;
    let run_result = command
        .wasi_cli_run()
        .call_run(&mut store_cell)
        .await
        .map_err(anyhow::Error::from)
        .context("calling wasi:cli/run")?;
    match run_result {
        Ok(()) => println!("[stdfs_runner] guest wasi:cli/run returned Ok"),
        Err(()) => anyhow::bail!("guest wasi:cli/run returned Err"),
    }

    // 2) Independently verify persistence. After `wac plug`, the composed
    //    component no longer re-exports ZeroFS's own `read-file`, so verification
    //    uses a SEPARATE, plain `guest.wasm` (passed as the 2nd arg) instantiated
    //    over the SAME object store. A fresh ZeroFS reading back the bytes proves
    //    the std::fs write really landed in ZeroFS-on-object-store, not in the
    //    consumer's own memory. (The stdout above already shows the std::fs
    //    read_to_string + read_dir round-trip through wasi:filesystem -> ZeroFS.)
    let Some(guest_path) = std::env::args().nth(2) else {
        println!(
            "[stdfs_runner] OK: std::fs program ran through ZeroFS (pass plain guest.wasm as \
             2nd arg to also verify persistence via a fresh ZeroFS instance)"
        );
        return Ok(());
    };
    let guest = Component::from_file(&engine, &guest_path)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading plain guest from {guest_path}"))?;
    let mut verify_store = Store::new(&engine, new_state(store));
    let zerofs = ZerofsComponent::instantiate_async(&mut verify_store, &guest, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating plain ZeroFS for verification")?;
    zerofs
        .call_mount(&mut verify_store)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(anyhow::Error::msg)
        .context("verify mount")?;
    let bytes = zerofs
        .call_read_file(&mut verify_store, "/data/hello.txt")
        .await
        .map_err(anyhow::Error::from)?
        .map_err(anyhow::Error::msg)
        .context("verify read-file /data/hello.txt")?;
    let text = String::from_utf8_lossy(&bytes);
    println!("[stdfs_runner] verified via a fresh ZeroFS read-file: /data/hello.txt = {text:?}");
    anyhow::ensure!(
        text == "hello from std::fs backed by ZeroFS",
        "verification mismatch: {text:?}"
    );
    println!("[stdfs_runner] OK: std::fs write landed in ZeroFS and persisted to the object store");
    Ok(())
}
