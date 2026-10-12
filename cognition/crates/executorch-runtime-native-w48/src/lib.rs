//! `executorch-runtime-native` — native implementation of the ADR-0004
//! Layer-1 primitive `host:executorch-runtime/runtime@0.1.0`, wired
//! against the [`executorch`](https://crates.io/crates/executorch) crate
//! (Barak Ugav's cxx-based Rust bindings over the ExecuTorch C++
//! runtime, currently 0.12.0 / ExecuTorch 1.4.0, Apache-2.0).
//!
//! Third sibling to cognition's `wasmos-host-primitives::onnx`
//! (via `ort`) and `wasmos-host-primitives::tvm` (via
//! `inflect-tvm-kernel::HostSession`). Same shape:
//!
//!   - Single `resource session` per loaded program.
//!   - Sessions live in the handler's internal side table
//!     (`Mutex<HashMap<u32, SessionInner>>`) rather than a
//!     consumer-owned `ResourceTable` — matches the ADR-0029
//!     `#[host_iface(sync)]` shape that landed in Session 3.
//!   - Public entrypoint is [`ExecutorchRuntimeHost`], installed
//!     via `.install_on(HostImports::new())` on the abstraction
//!     path, or `sync_bridge_resource::install_host_call` on
//!     raw-wasmtime linkers. Same shape as the ADR-0029-migrated
//!     ORT and TVM siblings in `wasmos-host-primitives`.
//!
//! ## What's different from the ORT / TVM siblings
//!
//!   1. `session::load` takes an extra `delegate: option<delegate>`
//!      selector. See [`native::build_backend_options`] for the mapping.
//!
//!   2. Input/output names are SYNTHESIZED (`input_0`, `input_1`, ...,
//!      `output` for single, `output_0`, `output_1`, ... for tuple).
//!      ExecuTorch's `MethodMeta` exposes only positional indices +
//!      type tags — the `.pte` serializer does not preserve the
//!      exported PyTorch parameter names. Callers must accept this
//!      convention or reach for a v0.2 satisfier that carries a
//!      sidecar name manifest. Enforced in [`native::resolve_input_index`].
//!
//!   3. `session::load` currently rides a `NamedTempFile` because the
//!      high-level `executorch::module::Module::new` takes a `Path`.
//!      Documented v0.2 upgrade: `BufferDataLoader` + the lower-level
//!      `Program` API, avoiding the tempfile.
//!
//! ## Wasm target
//!
//! Compiles to an empty rlib. The C++-linking dependencies are gated
//! by `[target.'cfg(not(target_family = "wasm"))'.dependencies]` in
//! Cargo.toml, so a `cargo build --target wasm32-wasip1 --workspace`
//! run from this repo's justfile still succeeds. This deviates from
//! cognition's `inflect-ort-kernel` "wasm builds fail loudly" stance
//! for one reason: this repo's workspace is currently wasm-primary
//! (`wasi-nn-executorch-component` is the shipping artifact), so the
//! silent wasm no-op is friendlier than a link error.

#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]

// Phase 3.B.2 sibling primitive `host:graph-loader/loader@0.1.0`. Lives
// in its own module so the bindgen! macro invocation stays isolated
// from the `host:executorch-runtime` one — two `bindgen!` calls in the
// same module fight over the generated `host::` namespace.
pub mod graph_loader;

// v0.3 graph-handle retention. `SessionCache` keeps hydrated
// `Module`s alive across `session::load` calls, keyed by blake3
// content-hash of the `.pte` bytes — closes the adopt-lane's warm-
// path gap vs native-rust. See `session_cache.rs` for the rationale
// and `docs/executorch-adopt-v03-graph-retention.md` for numbers.
#[cfg(not(target_family = "wasm"))]
pub mod session_cache;

#[cfg(not(target_family = "wasm"))]
pub mod native;

#[cfg(not(target_family = "wasm"))]
pub use native::{
    runtime, stream_model_into_region, stream_model_into_regions, Delegate, Dim, ElementType,
    ExecutorchRuntimeError, ExecutorchRuntimeHost, ExecutorchSession, ExecutorchSessionResource,
    LoadedRegion, NamedTensor, RunElementType, RunTensor, SessionOpenError, StreamModelError,
    Tensor, TensorData, TensorSchema, DEFAULT_REGION_CAPACITY,
    INTERFACE_NAME as EXECUTORCH_RUNTIME_IFACE,
};

// v0.3 graph-handle retention — top-level re-export so consumers say
// `executorch_runtime_native::SessionCache` instead of the deeper
// module path. Same discipline as the sibling re-exports above.
#[cfg(not(target_family = "wasm"))]
pub use session_cache::{ContentHash, SessionCache};

// Phase 3.B.2 re-exports so callers say
// `executorch_runtime_native::GraphLoaderHost` instead of the deeper
// path. Same discipline as the sibling primitive re-exports above.
#[cfg(not(target_family = "wasm"))]
pub use graph_loader::{
    loader as graph_loader_iface, map_stream_model_error, GraphLoaderHost,
    GRAPH_LOADER_IFACE,
};

// ── wasm target: empty crate ─────────────────────────────────────────
//
// Everything above is target-gated. On wasm, this crate is an empty
// rlib — a `cargo build --target wasm32-wasip1 --workspace` from the
// justfile still succeeds. See Cargo.toml for the deps-side gate.
