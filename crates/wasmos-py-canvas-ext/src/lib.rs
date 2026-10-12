//! Host-side harness for the two-layer architecture pilot.
//!
//! Loads a wasm component (Rust guest OR minimal CPython-with-cap
//! wasm) and binds the `CanvasRecorderService` on its execution
//! context. The recorder captures the op sequence; the acceptance
//! test asserts that two independently-written guests, consuming
//! the same WIT via two Layer-1 adapters, produce IDENTICAL op
//! sequences.
//!
//! Mirrors `wasmos-py-sqlite-ext` structurally; this crate is the
//! Canvas-shaped analogue.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use bytes::Bytes;
use wasmos_canvas_recorder::{CanvasRecorder, CanvasRecorderService};
use wasmos_runtime_api::{
    CompiledComponent, ComponentSource, ExecutionContext, Instance, Preopen, Runtime,
    RuntimeConfig, ServiceRegistry, Value, WasiEnvironment,
};
use wasmos_runtime_select::SelectedRuntime;

/// Public shared recorder + runtime glue.
pub struct CanvasHost {
    runtime: SelectedRuntime,
    recorder: CanvasRecorder,
    registry: ServiceRegistry,
}

impl CanvasHost {
    pub async fn new() -> anyhow::Result<Self> {
        let runtime = SelectedRuntime::new(RuntimeConfig::default())
            .context("select runtime")?;
        let recorder = CanvasRecorder::new();
        let registry = ServiceRegistry::new()
            .register(CanvasRecorderService::new(recorder.clone()));
        Ok(Self {
            runtime,
            recorder,
            registry,
        })
    }

    pub fn recorder(&self) -> CanvasRecorder {
        self.recorder.clone()
    }

    pub async fn compile_from_path(
        &self,
        path: impl AsRef<Path>,
    ) -> anyhow::Result<CompiledComponent> {
        let path = path.as_ref();
        let bytes = Bytes::from(
            std::fs::read(path).with_context(|| format!("read {}", path.display()))?,
        );
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("canvas-guest")
            .to_string();
        self.runtime
            .compile_component(
                ComponentSource::Bytes { bytes, name: Some(name) },
                Default::default(),
            )
            .await
            .context("compile component")
    }

    pub async fn instantiate(
        &self,
        component: &CompiledComponent,
        wasi: WasiEnvironment,
    ) -> anyhow::Result<Instance> {
        let ctx = ExecutionContext::new()
            .with_wasi(wasi)
            .with_services(&self.registry)
            .context("bind services")?;
        self.runtime
            .instantiate(component, ctx)
            .await
            .context("instantiate")
    }
}

/// Default path to the minimal CPython wasm this crate builds for
/// the Python side of the pilot. Env override:
/// `WASMOS_PY_CANVAS_CORE_WASM`.
pub fn default_py_canvas_core_wasm() -> Option<PathBuf> {
    let candidate = PathBuf::from(
        std::env::var_os("WASMOS_PY_CANVAS_CORE_WASM").unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/py-canvas-core/wasmos-py-canvas-core.wasm")
                .into_os_string()
        }),
    );
    candidate.exists().then_some(candidate)
}

/// Default path to the Rust smoke guest built from
/// `../wasmos-canvas-recorder/tests/guest/`.
pub fn default_rust_guest_wasm() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../wasmos-canvas-recorder/tests/guest/target/wasm32-wasip2/release/wasmos_canvas_smoke_guest.wasm");
    p.exists().then_some(p)
}

/// Convenience: build a sandboxed `WasiEnvironment` for the Rust
/// guest (no extra preopens / env; Rust guest doesn't need them).
pub fn sandboxed_wasi() -> WasiEnvironment {
    WasiEnvironment::sandboxed()
}

/// Decode the Rust guest's `run() -> result<u32, string>` into
/// Ok(count) / Err(message).
pub fn decode_run_result(values: &[Value]) -> anyhow::Result<u32> {
    match values.first() {
        Some(Value::Result(Ok(Some(inner)))) => match inner.as_ref() {
            Value::U32(n) => Ok(*n),
            other => anyhow::bail!("expected U32, got {other:?}"),
        },
        Some(Value::Result(Err(Some(payload)))) => match payload.as_ref() {
            Value::String(s) => anyhow::bail!("guest run() returned Err({s:?})"),
            other => anyhow::bail!("expected err(string), got {other:?}"),
        },
        other => anyhow::bail!("expected result<u32, string>, got {other:?}"),
    }
}

/// Build a wasi environment that mounts Sapera's CPython tree + the
/// pilot's Python test directory. Used by the Python-guest side of
/// the acceptance test.
pub fn python_wasi_env(
    cpython_root: impl AsRef<Path>,
    python_root: impl AsRef<Path>,
    script_guest_path: &str,
) -> (
    WasiEnvironment,
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
) {
    let (wasi, stdout_cap) = WasiEnvironment::sandboxed()
        .with_preopen(Preopen::read_only(cpython_root.as_ref().to_owned(), "/"))
        .with_preopen(Preopen::read_only(python_root.as_ref().to_owned(), "/pytests"))
        .with_env(
            "PYTHONPATH",
            "/pytests:/Lib:/cross-build/wasm32-wasip2/build/lib.wasi-wasm32-3.14",
        )
        .with_env("PYTHONDONTWRITEBYTECODE", "1")
        .with_arg("python")
        .with_arg(script_guest_path)
        .with_stdout_capture();
    let (wasi, stderr_cap) = wasi.with_stderr_capture();
    (wasi, stdout_cap, stderr_cap)
}
