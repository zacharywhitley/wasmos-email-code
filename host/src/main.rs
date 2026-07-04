// Async host: the object-store import is implemented as an ASYNC host function
// backed by the native `object_store` crate (in-memory by default, real S3 when
// env-configured). With `async_support`, wasmtime suspends the guest's fiber at
// the import call while the host awaits real (possibly network) I/O, then
// resumes it — so ZeroFS's internal block_on never has to yield to the host
// reactor. This is what makes a real, async S3-backed object store work.
//
// Config via env (any set -> S3): ZEROFS_S3_BUCKET, ZEROFS_S3_ENDPOINT,
// ZEROFS_S3_REGION, AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY.

use std::sync::Arc;

use anyhow::{Context, Result};
use futures::StreamExt;
use object_store::path::Path as OsPath;
use object_store::{CopyMode, CopyOptions, GetOptions, GetRange, ObjectStore, PutPayload};
use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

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

// The async object-store import, backed by the native object_store trait.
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
        // `delete` (single) is a non-dyn-safe extension method; use the
        // object-safe `delete_stream` with one path and drain it.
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

/// Pick the object store backend: real S3 if `ZEROFS_S3_BUCKET` is set, else in-memory.
fn make_store() -> Result<(Arc<dyn ObjectStore>, String)> {
    if let Ok(bucket) = std::env::var("ZEROFS_S3_BUCKET") {
        let mut b = object_store::aws::AmazonS3Builder::new()
            .with_bucket_name(&bucket)
            .with_virtual_hosted_style_request(false); // path-style (MinIO)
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

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let wasm_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "target/wasm32-wasip1/debug/guest.wasm".to_string());

    let mut config = Config::new();
    config.async_support(true);
    let engine = Engine::new(&config)?;
    let component = Component::from_file(&engine, &wasm_path)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {wasm_path}"))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .map_err(anyhow::Error::from)
        .context("adding wasi to linker")?;
    zerofs::component::object_store::add_to_linker::<_, HasSelf<HostState>>(&mut linker, |s| s)
        .map_err(anyhow::Error::from)
        .context("adding object-store import")?;

    let (store, backend) = make_store()?;
    println!("[host] object-store backend: {backend}");
    let state = HostState {
        wasi: WasiCtxBuilder::new()
            .inherit_stdout()
            .inherit_stderr()
            .build(),
        table: ResourceTable::new(),
        store,
    };
    let mut store = Store::new(&engine, state);

    let bindings = ZerofsComponent::instantiate_async(&mut store, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating component")?;

    println!(
        "[host] {}",
        bindings
            .call_version(&mut store)
            .await
            .map_err(anyhow::Error::from)?
    );

    guest(bindings.call_mount(&mut store).await, "mount")?;

    // Durability across process restarts: read a run counter that a PREVIOUS
    // host process persisted (to the object store, e.g. S3), then increment and
    // write it back. Running this binary repeatedly against the same store must
    // show the counter climbing — proof the filesystem survives process exit.
    let counter_path = "/run-counter.txt";
    let prev: u64 = match bindings.call_read_file(&mut store, counter_path).await {
        Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).trim().parse().unwrap_or(0),
        _ => 0,
    };
    let run = prev + 1;
    guest(
        bindings
            .call_write_file(&mut store, counter_path, run.to_string().as_bytes())
            .await,
        "write run-counter",
    )?;
    // Durability barrier: make the write survive this process's exit.
    guest(bindings.call_sync(&mut store).await, "sync")?;
    if prev == 0 {
        println!("[host] durability: first run against this store; run-counter now 1");
    } else {
        println!("[host] durability: a PREVIOUS process left run-counter={prev}; now {run}");
    }
    let root = guest(bindings.call_list_dir(&mut store, "/").await, "list-dir /")?;

    // Exercise the exported wasi:filesystem too.
    use exports::wasi::filesystem::types::{DescriptorFlags, OpenFlags, PathFlags};
    let dirs = bindings
        .wasi_filesystem_preopens()
        .call_get_directories(&mut store)
        .await
        .map_err(anyhow::Error::from)?;
    let (rootfd, _) = dirs.into_iter().next().context("no preopen")?;
    let types = bindings.wasi_filesystem_types();
    let d = types.descriptor();
    let fd = d
        .call_open_at(
            &mut store,
            rootfd,
            PathFlags::empty(),
            "wasi.txt",
            OpenFlags::CREATE,
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("open-at: {e:?}"))?;
    let m = b"via wasi:filesystem over the async import".to_vec();
    d.call_write(&mut store, fd, &m, 0)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("write: {e:?}"))?;
    let (back, _) = d
        .call_read(&mut store, fd, 4096, 0)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("read: {e:?}"))?;
    anyhow::ensure!(back == m, "wasi read-back mismatch");

    // Durability via the POSIX path: open, write, then the descriptor's `sync`
    // (fsync) makes it durable — no top-level `sync` export call. Running this
    // binary repeatedly must show this counter climb too, proving the wired-up
    // wasi:filesystem `sync`/`sync-data` are real durability barriers.
    let wcfd = d
        .call_open_at(
            &mut store,
            rootfd,
            PathFlags::empty(),
            "wasi-counter.txt",
            OpenFlags::CREATE,
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("open wasi-counter: {e:?}"))?;
    let wprev: u64 = match d.call_read(&mut store, wcfd, 4096, 0).await {
        Ok(Ok((bytes, _))) => String::from_utf8_lossy(&bytes).trim().parse().unwrap_or(0),
        _ => 0,
    };
    let wrun = wprev + 1;
    // Truncate then write so a shorter number never leaves stale trailing bytes.
    d.call_set_size(&mut store, wcfd, 0)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("truncate wasi-counter: {e:?}"))?;
    // A buffered `write` returns once staged (no object-store round-trip); the
    // following descriptor `sync` (fsync) is the one that costs S3 round-trips.
    let t_w = std::time::Instant::now();
    d.call_write(&mut store, wcfd, wrun.to_string().as_bytes(), 0)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("write wasi-counter: {e:?}"))?;
    let write_ms = t_w.elapsed().as_secs_f64() * 1e3;
    // The durability barrier: the wired-up descriptor `sync` -> client_fsync.
    let t_s = std::time::Instant::now();
    d.call_sync(&mut store, wcfd)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("wasi sync: {e:?}"))?;
    let sync_ms = t_s.elapsed().as_secs_f64() * 1e3;
    println!(
        "[host] durability (wasi sync): wasi-counter {wprev} -> {wrun} \
         (buffered write {write_ms:.1}ms, fsync {sync_ms:.1}ms)"
    );

    println!("[host] list / -> {root:?}");
    println!(
        "[host] wasi:filesystem read back {:?}",
        String::from_utf8_lossy(&back)
    );
    println!("[host] OK: ZeroFS works over the ASYNC object-store import ({backend})");
    Ok(())
}

/// Unwrap a guest export result: outer is a trap, inner is the WIT `result<_, string>`.
fn guest<T>(r: wasmtime::Result<Result<T, String>>, ctx: &str) -> Result<T> {
    r.map_err(anyhow::Error::from)
        .with_context(|| ctx.to_string())?
        .map_err(|e| anyhow::anyhow!("{ctx}: {e}"))
}
