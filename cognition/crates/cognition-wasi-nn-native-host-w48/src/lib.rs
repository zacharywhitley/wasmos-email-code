//! Native `wasi:nn@0.2.0-rc-2024-10-28` satisfier for cognition
//! hosts — thin wrapper around `wasmtime-wasi-nn` that
//! pre-selects the backends cognition cares about (OpenVINO +
//! ONNX Runtime + optionally PyTorch).
//!
//! # Positioning
//!
//! Additive to the existing per-engine Layer-1 primitive family
//! (`host:openvino-runtime`, `host:onnx-runtime`,
//! `host:tvm-runtime`, `host:litert-runtime`,
//! `host:executorch-runtime`).  A wasm guest can reach the same
//! native engines through **either** seam:
//!
//! - The engine-specific primitive — richer surface (device
//!   strings, execution providers, etc.); imported by the
//!   `inference-provider-{ort,openvino,tvm,litert,executorch}`
//!   wasm components.
//! - Standard `wasi:nn` — smaller surface (opaque bytes + a
//!   graph-encoding enum); satisfied by this crate on the
//!   native side, reachable directly from any wasm guest that
//!   speaks the standard interface (e.g. the
//!   `wasi-nn-{ort,tvm,litert,executorch}-component` family
//!   already in the workspace, or any external wasi:nn
//!   consumer).
//!
//! # Backend selection
//!
//! wasmtime-wasi-nn's backend set is compile-time — features
//! on the *dep* pick which of `openvino`, `onnx`, `pytorch`,
//! `winml` link in.  At runtime the dispatch happens on
//! `wasi:nn/graph.graph-encoding`:
//!
//! - `openvino`      → OpenVINO
//! - `onnx`          → ONNX Runtime
//! - `pytorch`       → libtorch (when the `pytorch` feature is on)
//! - `tensorflow` / `tensorflowlite` / `ggml` → NOT satisfied here.
//!   Reach them via the wasm-component family or the engine-
//!   specific primitives; wasmtime-wasi-nn upstream doesn't ship
//!   these backends.
//! - `autodetect`    → per-backend probe (each backend gets a
//!   look at the bytes; first match wins).
//!
//! # Host prerequisites
//!
//! - **OpenVINO backend**: `brew install openvino` on macOS
//!   (2026.3.1 or newer).  Also required by
//!   `cognition-openvino-adapter` — the two use the same install.
//! - **ONNX backend**: nothing to install; `download-binaries`
//!   feature fetches the ORT dylib into `target/` at build.  Same
//!   as `cognition-ort-adapter`.  Note the brew onnxruntime /
//!   protobuf dylib mismatch tracked in auto-memory
//!   `ort_brew_protobuf_dylib_mismatch` still applies if brew's
//!   version ends up on the runtime search path.
//! - **PyTorch backend** (opt-in via `--features pytorch`):
//!   Requires libtorch **2.4.0** specifically — torch-sys 0.17.0
//!   (bundled by wasmtime-wasi-nn 48.0.1) hardcodes that pin and
//!   the C++ headers ABI-drifted incompatibly by 2.5.  Brew's
//!   current `pytorch` formula ships 2.13.0 which does NOT
//!   compile against torch-sys 0.17.0.  Workaround: download
//!   the libtorch 2.4.0 CXX11 ABI tarball from
//!   `https://pytorch.org/get-started/previous-versions/` and
//!   point `LIBTORCH=<path-to-libtorch-2.4>` at build.  Removing
//!   the version pin is a torch-sys / tch upstream concern —
//!   when wasmtime-wasi-nn bumps past the current pins, this
//!   footnote goes away.
//!
//! # Wiring
//!
//! See the top of `add_wasi_nn_to_linker` below for the exact
//! signature and a live example.  The short version:
//!
//! ```text
//! let mut linker: Linker<HostState> = Linker::new(&engine);
//! add_wasi_nn_to_linker(&mut linker, view_getter)?;
//! ```
//!
//! where `view_getter` returns `WasiNnView::new(&mut state.table,
//! &mut state.wasi_nn)`.

#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]

#[cfg(not(target_family = "wasm"))]
use wasmtime::component::Linker;

#[cfg(not(target_family = "wasm"))]
pub use wasmtime_wasi_nn::wit::{WasiNnCtx, WasiNnView};

/// Register `wasi:nn@0.2.0-rc-2024-10-28` on `linker`.
///
/// `view_getter` is a plain `fn` pointer (not an `impl Fn`
/// closure — the wasmtime-wasi-nn 48.x API strictly requires the
/// `fn` shape).  Given a `&mut T` HostState, the getter must
/// return a fresh [`WasiNnView`] built from that state's
/// `ResourceTable` and [`WasiNnCtx`].  A typical impl:
///
/// ```no_run
/// use cognition_wasi_nn_native_host_w48::{WasiNnCtx, WasiNnView};
/// use wasmtime::component::ResourceTable;
///
/// struct MyHost { table: ResourceTable, wasi_nn: WasiNnCtx }
/// fn view(s: &mut MyHost) -> WasiNnView<'_> {
///     WasiNnView::new(&mut s.table, &mut s.wasi_nn)
/// }
/// ```
///
/// The backends actually available at runtime are determined by
/// the crate features enabled at build time (see the top-level
/// doc comment).  Requesting a `graph-encoding` for a backend
/// that wasn't compiled in returns
/// `wasi:nn/errors::error-code::invalid-argument` from the
/// guest side (wasmtime-wasi-nn looks up the encoding in its
/// registered `backends: HashMap<GraphEncoding, Backend>`).
#[cfg(not(target_family = "wasm"))]
pub fn add_wasi_nn_to_linker<T: 'static>(
    linker: &mut Linker<T>,
    view_getter: fn(&mut T) -> WasiNnView<'_>,
) -> wasmtime::Result<()> {
    wasmtime_wasi_nn::wit::add_to_linker(linker, view_getter)
}

/// Convenience: build a default [`WasiNnCtx`] wired to every
/// backend this build enabled.
///
/// Backends load lazily on first `wasi:nn/graph.load` call, so
/// having `openvino` in the linked set does NOT pay the OpenVINO
/// initialization cost until a guest actually asks for it.
#[cfg(not(target_family = "wasm"))]
pub fn default_ctx() -> WasiNnCtx {
    // `preload(&[])` returns (Vec<Backend>, Registry) with every
    // feature-enabled backend and an empty graph registry.
    // `load-by-name` is a no-op with an empty registry; the raw
    // `graph::load(bytes, encoding, target)` path is what
    // cognition consumers use anyway.
    let (backends, registry) = wasmtime_wasi_nn::preload(&[])
        .expect("wasmtime-wasi-nn: default backend registry loads clean");
    WasiNnCtx::new(backends, registry)
}
