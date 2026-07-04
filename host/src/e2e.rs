// E2E host: loads the COMPOSED ZeroFS-over-S3 component
// (s3-adapter/composed/zerofs_s3.wasm) and drives a filesystem round-trip that
// goes all the way through: ZeroFS -> s3-adapter -> s3-wasm -> aws-sigv4 -> S3.
//
// Unlike src/main.rs, this host does NOT implement object-store: that seam is
// satisfied inside the composed component by the adapter. The host instead
// provides wasi:http/outgoing-handler (real network egress) and the S3 config
// env vars the adapter reads.
//
// Requires an S3 endpoint. For local MinIO:
//   docker run -d --name zerofs-minio -p 9000:9000 \
//     -e MINIO_ROOT_USER=minioadmin -e MINIO_ROOT_PASSWORD=minioadmin \
//     minio/minio server /data
//   (and create a bucket named by ZEROFS_S3_BUCKET)
//
// Run:
//   ZEROFS_S3_BUCKET=zerofs ZEROFS_S3_ENDPOINT=http://localhost:9000 \
//   ZEROFS_S3_REGION=us-east-1 AWS_ACCESS_KEY_ID=minioadmin \
//   AWS_SECRET_ACCESS_KEY=minioadmin \
//   cargo run -p host --bin e2e -- s3-adapter/composed/zerofs_s3.wasm

use std::path::PathBuf;

use anyhow::{Context, Result};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_http::p2::{WasiHttpCtxView, WasiHttpView};
use wasmtime_wasi_http::WasiHttpCtx;

wasmtime::component::bindgen!({
    path: "../guest/wit",
    world: "zerofs-component",
    require_store_data_send: true,
    // wasi:http is async: generate async export calls and drive them on tokio.
    imports: { default: async },
    exports: { default: async },
    with: {
        "wasi:io/error": wasmtime_wasi::p2::bindings::io::error,
        "wasi:io/poll": wasmtime_wasi::p2::bindings::io::poll,
        "wasi:io/streams": wasmtime_wasi::p2::bindings::io::streams,
        "wasi:clocks/wall-clock": wasmtime_wasi::p2::bindings::clocks::wall_clock,
    },
});

/// Host state: WASI + WASI-HTTP. No object-store here.
struct HostState {
    wasi: WasiCtx,
    http: WasiHttpCtx,
    table: ResourceTable,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl WasiHttpView for HostState {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: Default::default(),
        }
    }
}

fn main() -> Result<()> {
    // wasi-http requires an async wasmtime + a reactor to drive outgoing
    // requests; use a current-thread tokio runtime.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(run())
}

async fn run() -> Result<()> {
    let wasm_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("s3-adapter/composed/zerofs_s3.wasm"));

    // Async support is always enabled in wasmtime 46; a default engine is fine.
    let engine = Engine::new(&Config::new())?;
    let component = Component::from_file(&engine, &wasm_path)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {}", wasm_path.display()))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .map_err(anyhow::Error::from)
        .context("adding wasi to linker")?;
    wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)
        .map_err(anyhow::Error::from)
        .context("adding wasi-http to linker")?;

    // Forward the S3 config env vars into the guest via wasi:cli/environment.
    let mut wasi_builder = WasiCtxBuilder::new();
    wasi_builder.inherit_stdout().inherit_stderr();
    for key in [
        "ZEROFS_S3_BUCKET",
        "ZEROFS_S3_ENDPOINT",
        "ZEROFS_S3_REGION",
        "ZEROFS_S3_PATH_STYLE",
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
    ] {
        if let Ok(val) = std::env::var(key) {
            wasi_builder.env(key, val);
        }
    }

    let state = HostState {
        wasi: wasi_builder.build(),
        http: WasiHttpCtx::new(),
        table: ResourceTable::new(),
    };
    let mut store = Store::new(&engine, state);

    let bindings = ZerofsComponent::instantiate_async(&mut store, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating composed component")?;

    println!(
        "[e2e] version: {}",
        bindings
            .call_version(&mut store)
            .await
            .map_err(anyhow::Error::from)?
    );

    guest(bindings.call_mount(&mut store).await, "mount")?;
    guest(
        bindings.call_make_dir(&mut store, "/docs").await,
        "make-dir /docs",
    )?;
    let payload = b"round-trip through ZeroFS -> adapter -> s3-wasm -> MinIO".to_vec();
    guest(
        bindings
            .call_write_file(&mut store, "/docs/readme.txt", &payload)
            .await,
        "write-file",
    )?;
    let got = guest(
        bindings
            .call_read_file(&mut store, "/docs/readme.txt")
            .await,
        "read-file",
    )?;
    anyhow::ensure!(got == payload, "read-back mismatch");
    let root = guest(bindings.call_list_dir(&mut store, "/").await, "list-dir /")?;

    println!(
        "[e2e] read back {} bytes: {:?}",
        got.len(),
        String::from_utf8_lossy(&got)
    );
    println!("[e2e] list / -> {root:?}");
    println!("[e2e] OK: filesystem round-trip persisted through real S3");
    Ok(())
}

fn guest<T>(r: wasmtime::Result<Result<T, String>>, ctx: &str) -> Result<T> {
    r.map_err(anyhow::Error::from)
        .with_context(|| ctx.to_string())?
        .map_err(|e| anyhow::anyhow!("{ctx}: {e}"))
}
