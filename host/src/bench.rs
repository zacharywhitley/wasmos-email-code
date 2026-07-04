// Benchmark host: measures object-store serialization under the single-fiber
// async model. Identical wiring to src/main.rs (async object-store import backed
// by native object_store, in-memory or S3 by env), but the import is
// INSTRUMENTED to record, per operation:
//   - a call count,
//   - total wall time spent inside host I/O,
//   - the MAXIMUM observed in-flight concurrency.
//
// The max-in-flight gauge is the smoking gun: if the guest is single-threaded on
// one fiber, wasmtime suspends the whole fiber at each import call, so at most
// ONE import can ever be in flight, no matter how much concurrency slatedb wants.
//
// It then drives a workload (write N files, sync, read them back) and prints
// per-phase wall time plus the import stats, so in-memory vs S3 isolates the
// network-serialization cost.
//
// Run (in-memory):
//   cargo run -p host --bin bench -- target/wasm32-wasip2/debug/guest.wasm 200
// Run (S3/MinIO):
//   ZEROFS_S3_BUCKET=zerofs ZEROFS_S3_ENDPOINT=http://localhost:9002 \
//   ZEROFS_S3_REGION=us-east-1 AWS_ACCESS_KEY_ID=minioadmin \
//   AWS_SECRET_ACCESS_KEY=minioadmin \
//   cargo run -p host --bin bench -- target/wasm32-wasip2/debug/guest.wasm 200

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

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

/// Instrumentation shared across every import call.
#[derive(Default)]
struct Stats {
    gets: AtomicU64,
    get_ranges: AtomicU64,
    heads: AtomicU64,
    puts: AtomicU64,
    deletes: AtomicU64,
    lists: AtomicU64,
    copies: AtomicU64,
    busy_ns: AtomicU64,
    bytes_get: AtomicU64,
    bytes_put: AtomicU64,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
}

impl Stats {
    fn enter(&self) {
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        let mut cur = self.max_in_flight.load(Ordering::SeqCst);
        while now > cur {
            match self
                .max_in_flight
                .compare_exchange(cur, now, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break,
                Err(v) => cur = v,
            }
        }
    }
    fn leave(&self, elapsed_ns: u64) {
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.busy_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    }
    fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            gets: self.gets.load(Ordering::Relaxed),
            get_ranges: self.get_ranges.load(Ordering::Relaxed),
            heads: self.heads.load(Ordering::Relaxed),
            puts: self.puts.load(Ordering::Relaxed),
            deletes: self.deletes.load(Ordering::Relaxed),
            lists: self.lists.load(Ordering::Relaxed),
            copies: self.copies.load(Ordering::Relaxed),
            busy_ns: self.busy_ns.load(Ordering::Relaxed),
            bytes_get: self.bytes_get.load(Ordering::Relaxed),
            bytes_put: self.bytes_put.load(Ordering::Relaxed),
            max_in_flight: self.max_in_flight.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct StatsSnapshot {
    gets: u64,
    get_ranges: u64,
    heads: u64,
    puts: u64,
    deletes: u64,
    lists: u64,
    copies: u64,
    busy_ns: u64,
    bytes_get: u64,
    bytes_put: u64,
    max_in_flight: usize,
}

impl std::ops::Sub for StatsSnapshot {
    type Output = StatsSnapshot;
    fn sub(self, o: StatsSnapshot) -> StatsSnapshot {
        StatsSnapshot {
            gets: self.gets - o.gets,
            get_ranges: self.get_ranges - o.get_ranges,
            heads: self.heads - o.heads,
            puts: self.puts - o.puts,
            deletes: self.deletes - o.deletes,
            lists: self.lists - o.lists,
            copies: self.copies - o.copies,
            busy_ns: self.busy_ns - o.busy_ns,
            bytes_get: self.bytes_get - o.bytes_get,
            bytes_put: self.bytes_put - o.bytes_put,
            // max is a running high-water mark, not additive
            max_in_flight: self.max_in_flight.max(o.max_in_flight),
        }
    }
}

impl StatsSnapshot {
    fn add(self, o: StatsSnapshot) -> StatsSnapshot {
        StatsSnapshot {
            gets: self.gets + o.gets,
            get_ranges: self.get_ranges + o.get_ranges,
            heads: self.heads + o.heads,
            puts: self.puts + o.puts,
            deletes: self.deletes + o.deletes,
            lists: self.lists + o.lists,
            copies: self.copies + o.copies,
            busy_ns: self.busy_ns + o.busy_ns,
            bytes_get: self.bytes_get + o.bytes_get,
            bytes_put: self.bytes_put + o.bytes_put,
            max_in_flight: self.max_in_flight.max(o.max_in_flight),
        }
    }
    fn calls(&self) -> u64 {
        self.gets
            + self.get_ranges
            + self.heads
            + self.puts
            + self.deletes
            + self.lists
            + self.copies
    }
    fn print(&self, label: &str, wall_ms: f64) {
        let calls = self.calls();
        let busy_ms = self.busy_ns as f64 / 1e6;
        println!(
            "  [{label}] wall {wall_ms:.1} ms | {calls} import calls | host-busy {busy_ms:.1} ms \
             ({:.1}% of wall) | max-in-flight {}",
            if wall_ms > 0.0 {
                100.0 * busy_ms / wall_ms
            } else {
                0.0
            },
            self.max_in_flight,
        );
        println!(
            "        get={} get_range={} head={} put={} delete={} list={} copy={} | \
             GET {} KiB, PUT {} KiB",
            self.gets,
            self.get_ranges,
            self.heads,
            self.puts,
            self.deletes,
            self.lists,
            self.copies,
            self.bytes_get / 1024,
            self.bytes_put / 1024,
        );
        if calls > 0 {
            println!(
                "        mean host latency/call: {:.2} ms",
                busy_ms / calls as f64
            );
        }
    }
}

struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    store: Arc<dyn ObjectStore>,
    stats: Arc<Stats>,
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
        self.stats.gets.fetch_add(1, Ordering::Relaxed);
        self.stats.enter();
        let t = Instant::now();
        let store = self.store.clone();
        let res = async {
            let r = store
                .get_opts(&OsPath::from(path), GetOptions::default())
                .await
                .map_err(oe)?;
            Ok(r.bytes().await.map_err(oe)?.to_vec())
        }
        .await;
        self.stats.leave(t.elapsed().as_nanos() as u64);
        if let Ok(ref v) = res {
            self.stats
                .bytes_get
                .fetch_add(v.len() as u64, Ordering::Relaxed);
        }
        res
    }

    async fn get_range(
        &mut self,
        path: String,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, StoreError> {
        self.stats.get_ranges.fetch_add(1, Ordering::Relaxed);
        self.stats.enter();
        let t = Instant::now();
        let store = self.store.clone();
        let opts = GetOptions {
            range: Some(GetRange::Bounded(offset..offset + length)),
            ..Default::default()
        };
        let res = async {
            let r = store
                .get_opts(&OsPath::from(path), opts)
                .await
                .map_err(oe)?;
            Ok(r.bytes().await.map_err(oe)?.to_vec())
        }
        .await;
        self.stats.leave(t.elapsed().as_nanos() as u64);
        if let Ok(ref v) = res {
            self.stats
                .bytes_get
                .fetch_add(v.len() as u64, Ordering::Relaxed);
        }
        res
    }

    async fn head(&mut self, path: String) -> Result<ObjectMeta, StoreError> {
        self.stats.heads.fetch_add(1, Ordering::Relaxed);
        self.stats.enter();
        let t = Instant::now();
        let store = self.store.clone();
        let opts = GetOptions {
            head: true,
            ..Default::default()
        };
        let res = async {
            let r = store
                .get_opts(&OsPath::from(path), opts)
                .await
                .map_err(oe)?;
            Ok(to_meta(r.meta))
        }
        .await;
        self.stats.leave(t.elapsed().as_nanos() as u64);
        res
    }

    async fn put(
        &mut self,
        path: String,
        data: Vec<u8>,
        mode: PutMode,
    ) -> Result<PutResult, StoreError> {
        use object_store::{PutMode as OsMode, PutOptions, UpdateVersion};
        self.stats.puts.fetch_add(1, Ordering::Relaxed);
        self.stats
            .bytes_put
            .fetch_add(data.len() as u64, Ordering::Relaxed);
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
        self.stats.enter();
        let t = Instant::now();
        let store = self.store.clone();
        let res = async {
            let r = store
                .put_opts(&OsPath::from(path), PutPayload::from(data), opts)
                .await
                .map_err(oe)?;
            Ok(PutResult {
                e_tag: r.e_tag,
                version: r.version,
            })
        }
        .await;
        self.stats.leave(t.elapsed().as_nanos() as u64);
        res
    }

    async fn delete(&mut self, path: String) -> Result<(), StoreError> {
        self.stats.deletes.fetch_add(1, Ordering::Relaxed);
        self.stats.enter();
        let t = Instant::now();
        let store = self.store.clone();
        let p = OsPath::from(path);
        let res = async {
            let mut s = store.delete_stream(futures::stream::once(async move { Ok(p) }).boxed());
            match s.next().await {
                None | Some(Ok(_)) | Some(Err(object_store::Error::NotFound { .. })) => Ok(()),
                Some(Err(e)) => Err(oe(e)),
            }
        }
        .await;
        self.stats.leave(t.elapsed().as_nanos() as u64);
        res
    }

    async fn list_objects(
        &mut self,
        prefix: Option<String>,
    ) -> Result<Vec<ObjectMeta>, StoreError> {
        self.stats.lists.fetch_add(1, Ordering::Relaxed);
        self.stats.enter();
        let t = Instant::now();
        let store = self.store.clone();
        let prefix = prefix.map(OsPath::from);
        let res = async {
            let mut stream = store.list(prefix.as_ref());
            let mut out = Vec::new();
            while let Some(m) = stream.next().await {
                out.push(to_meta(m.map_err(oe)?));
            }
            Ok(out)
        }
        .await;
        self.stats.leave(t.elapsed().as_nanos() as u64);
        res
    }

    async fn copy(&mut self, source: String, dest: String) -> Result<(), StoreError> {
        self.stats.copies.fetch_add(1, Ordering::Relaxed);
        self.stats.enter();
        let t = Instant::now();
        let store = self.store.clone();
        let res = store
            .copy_opts(
                &OsPath::from(source),
                &OsPath::from(dest),
                CopyOptions::default(),
            )
            .await
            .map_err(oe);
        self.stats.leave(t.elapsed().as_nanos() as u64);
        res
    }

    async fn copy_if_not_exists(&mut self, source: String, dest: String) -> Result<(), StoreError> {
        self.stats.copies.fetch_add(1, Ordering::Relaxed);
        self.stats.enter();
        let t = Instant::now();
        let store = self.store.clone();
        let opts = CopyOptions {
            mode: CopyMode::Create,
            ..Default::default()
        };
        let res = store
            .copy_opts(&OsPath::from(source), &OsPath::from(dest), opts)
            .await
            .map_err(oe);
        self.stats.leave(t.elapsed().as_nanos() as u64);
        res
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

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let wasm_path = args
        .next()
        .unwrap_or_else(|| "target/wasm32-wasip2/debug/guest.wasm".to_string());
    let n: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(200);
    let file_size: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(4096);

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
    let stats = Arc::new(Stats::default());
    println!("[bench] backend: {backend} | N={n} files x {file_size} bytes");
    let state = HostState {
        wasi: WasiCtxBuilder::new()
            .inherit_stdout()
            .inherit_stderr()
            .build(),
        table: ResourceTable::new(),
        store,
        stats: stats.clone(),
    };
    let mut store = Store::new(&engine, state);

    let bindings = ZerofsComponent::instantiate_async(&mut store, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating component")?;

    // Unique per-run dir so repeated runs against a persistent bucket (S3) do
    // not collide with a previously-persisted /bench tree.
    let run_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = format!("/bench-{run_id}");
    guest(bindings.call_mount(&mut store).await, "mount")?;
    guest(bindings.call_make_dir(&mut store, &dir).await, "mkdir dir")?;
    guest(bindings.call_sync(&mut store).await, "sync warm")?;

    let payload: Vec<u8> = (0..file_size).map(|i| (i * 31 + 7) as u8).collect();

    // ---- WRITE phase ----
    let before = stats.snapshot();
    let t0 = Instant::now();
    for i in 0..n {
        let path = format!("{dir}/f{i:05}.bin");
        guest(
            bindings.call_write_file(&mut store, &path, &payload).await,
            "write",
        )?;
    }
    let write_wall = t0.elapsed().as_secs_f64() * 1000.0;
    let write_stats = stats.snapshot() - before;

    // ---- SYNC (durability barrier) ----
    let before_sync = stats.snapshot();
    let ts = Instant::now();
    guest(bindings.call_sync(&mut store).await, "sync")?;
    let sync_wall = ts.elapsed().as_secs_f64() * 1000.0;
    let sync_stats = stats.snapshot() - before_sync;

    // ---- READ phase ----
    let before_read = stats.snapshot();
    let tr = Instant::now();
    let mut total_read = 0usize;
    for i in 0..n {
        let path = format!("{dir}/f{i:05}.bin");
        let got = guest(bindings.call_read_file(&mut store, &path).await, "read")?;
        total_read += got.len();
    }
    let read_wall = tr.elapsed().as_secs_f64() * 1000.0;
    let read_stats = stats.snapshot() - before_read;
    anyhow::ensure!(total_read == n * file_size, "read-back size mismatch");

    // ---- RE-READ phase (same files) ----
    // Second pass over the identical files. If slatedb's moka block cache is
    // active, the blocks are already resident and this pass should issue far
    // fewer object-store calls than the first, isolating cache effectiveness.
    let before_reread = stats.snapshot();
    let trr = Instant::now();
    let mut total_reread = 0usize;
    for i in 0..n {
        let path = format!("{dir}/f{i:05}.bin");
        let got = guest(bindings.call_read_file(&mut store, &path).await, "reread")?;
        total_reread += got.len();
    }
    let reread_wall = trr.elapsed().as_secs_f64() * 1000.0;
    let reread_stats = stats.snapshot() - before_reread;
    anyhow::ensure!(total_reread == n * file_size, "reread size mismatch");

    println!("\n== RESULTS ({backend}) ==");
    println!("WRITE {n} files:");
    write_stats.print("write", write_wall);
    println!("  per-file: {:.2} ms", write_wall / n as f64);
    println!("SYNC:");
    sync_stats.print("sync", sync_wall);
    println!("READ {n} files (cold):");
    read_stats.print("read", read_wall);
    println!("  per-file: {:.2} ms", read_wall / n as f64);
    println!("RE-READ {n} files (warm cache):");
    reread_stats.print("reread", reread_wall);
    println!("  per-file: {:.2} ms", reread_wall / n as f64);

    let total = write_stats
        .add(sync_stats)
        .add(read_stats)
        .add(reread_stats);
    println!(
        "\nTOTAL: {} import calls, host-busy {:.1} ms, MAX in-flight = {} (1 == fully serialized)",
        total.calls(),
        total.busy_ns as f64 / 1e6,
        total.max_in_flight,
    );

    Ok(())
}

fn guest<T>(r: wasmtime::Result<Result<T, String>>, ctx: &str) -> Result<T> {
    r.map_err(anyhow::Error::from)
        .with_context(|| ctx.to_string())?
        .map_err(|e| anyhow::anyhow!("{ctx}: {e}"))
}
