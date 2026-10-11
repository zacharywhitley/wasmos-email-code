//! `native` — the `#[cfg(not(target_family = "wasm"))]` host binding
//! for `host:executorch-runtime/runtime@0.1.0`.
//!
//! This module carries:
//!   - The `bindgen!` invocation that generates the WIT trait shapes
//!     (kept here rather than pushed down into a submodule so it can
//!     reference [`ExecutorchSession`] via the crate-local
//!     `crate::native::ExecutorchSession` path).
//!   - The `ExecutorchSession` resource-table carrier.
//!   - The `ExecutorchRuntimeCtx` / `ExecutorchRuntimeData` HasData
//!     plumbing and [`add_executorch_runtime_to_linker`].
//!
//! Everything else lives in a topically-cohesive submodule with its
//! own colocated tests:
//!
//!   - [`errors`] — `map_et_error` (ExecuTorch → WIT error mapping).
//!   - [`backend_options`] — `build_backend_options` (delegate →
//!     `LoadBackendOptionsMap`).
//!   - [`names`] — `synth_input_names` / `synth_output_names` /
//!     `resolve_input_index`.
//!   - [`tensor`] — WIT ↔ EValue tensor conversion + the f16 bit-cast
//!     helpers.
//!   - [`session`] — `runtime::Host` + `runtime::HostSession` impls
//!     (load / load_by_handle / load_by_handles / method_names /
//!     input_names / output_names / run / drop).
//!   - [`tiered`] — Tiered-VM (tvm-wasm) file-loading helpers
//!     `stream_model_into_region` + `stream_model_into_regions` and
//!     the `StreamModelError` / `LoadedRegion` / `DEFAULT_REGION_CAPACITY`
//!     surface.

use wasmtime::component::{HasData, Linker, ResourceTable};

use tempfile::NamedTempFile;

use executorch::module::Module;

use tvm_wasmtime::SharedTvmHost;

// v0.3 graph-handle retention (see src/session_cache.rs).
use std::sync::Arc;
use crate::session_cache::{CachedEntry, SessionCache};

// ── bindgen! ─────────────────────────────────────────────────────
//
// Point at the shared repo-root WIT tree. Same shape as
// `wasmos-host-primitives::onnx` / `::tvm` (see
// `crates/wasmos-host-primitives/src/{onnx,tvm}.rs`) — cognition's
// `wit/` has `world.wit` at the root so `../../wit` resolves the
// whole dep graph via `wit/deps/*` without a `deps/…` suffix.
//
// `imports: { default: trappable }` — wasmtime 47's replacement
// for the wasmtime 34 `trappable_imports: true` short-hand.
// Interface functions return `wasmtime::Result<_>` so a host impl
// can trap (we return trap-free `Ok(Err(runtime_error))` for the
// domain-error paths — traps are reserved for wasmtime-side
// failures like a broken resource handle).
//
// `with:` substitutes the imported `session` resource with our
// own [`ExecutorchSession`] carrier so the generated trait methods
// take/return `Resource<ExecutorchSession>` directly.
wasmtime::component::bindgen!({
    path: "../../wit",
    interfaces: "import host:executorch-runtime/runtime@0.1.0;",
    with: {
        "host:executorch-runtime/runtime.session": crate::native::ExecutorchSession,
    },
    imports: { default: trappable },
});

pub use host::executorch_runtime::runtime;

mod backend_options;
mod errors;
mod names;
mod session;
mod tensor;
mod tiered;

// Re-export the surface that the crate-root `pub use native::{...}`
// line at `src/lib.rs` expects. `runtime` is already `pub use`'d
// above; `ExecutorchSession`, `ExecutorchRuntimeCtx`,
// `add_executorch_runtime_to_linker`, and `ExecutorchRuntimeData`
// live in this file directly.
pub use backend_options::build_backend_options;
pub use names::{resolve_input_index, synth_input_names, synth_output_names};
pub use tensor::{f16_bits_from_wit, f16_bits_to_wit};
pub use tiered::{
    stream_model_into_region, stream_model_into_regions, LoadedRegion, StreamModelError,
    DEFAULT_REGION_CAPACITY,
};

// ── session carrier ──────────────────────────────────────────────

/// Backing store for one imported `host:executorch-runtime/runtime.session`
/// resource. Owns the [`executorch::module::Module`] plus the
/// `NamedTempFile` the .pte bytes were spooled to.
///
/// Dropping the guest handle runs [`runtime::HostSession::drop`],
/// which removes this entry from the resource table, which drops
/// the Module (releases C++ Program + Method allocations) and then
/// the tempfile (which unlinks it).
///
/// v0.3 graph-handle retention: if `cached_owner` is `Some`, the
/// module was borrowed from a [`SessionCache`] entry and will be
/// returned on drop instead of freed. `_backing_file` is `None` in
/// that case because the cache entry owns the backing file (it
/// outlives every session that borrowed the module).
/// Error type returned by the Rust-native constructors
/// [`ExecutorchSession::open`] and
/// [`ExecutorchSession::open_from_path`].  Distinct from the
/// WIT `runtime-error` type on the guest boundary — kept as a
/// plain string so consumers (the sibling
/// `cognition-executorch-adapter`) can lift into their own
/// error taxonomy without pulling in the wasmtime-bindgen'd
/// enum.
#[derive(Clone, Debug)]
pub struct SessionOpenError(pub String);

impl std::fmt::Display for SessionOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SessionOpenError {}

impl From<String> for SessionOpenError {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for SessionOpenError {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

/// Element type for a Rust-native input / output tensor
/// passed to [`ExecutorchSession::run`].  Matches the six
/// scalar types the WIT-side session accepts.  Kept as a
/// plain enum so this crate's Rust API doesn't force
/// consumers to depend on cognition-runtime.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RunElementType {
    F32,
    F16,
    I32,
    I64,
    U8,
    I8,
}

/// One input / output tensor for the Rust-native run path.
/// `shape` is the tensor's dimensions in the ExecuTorch
/// convention (row-major, BHWC or BHWDC depending on op).
/// `data` is the raw byte payload — length must be
/// `shape.iter().product() * sizeof(element_type)`.
#[derive(Clone, Debug)]
pub struct RunTensor {
    pub element_type: RunElementType,
    pub shape: Vec<u64>,
    pub data: Vec<u8>,
}

impl RunTensor {
    fn element_size_bytes(&self) -> usize {
        match self.element_type {
            RunElementType::F32 | RunElementType::I32 => 4,
            RunElementType::F16 => 2,
            RunElementType::I64 => 8,
            RunElementType::U8 | RunElementType::I8 => 1,
        }
    }

    fn numel(&self) -> usize {
        self.shape.iter().product::<u64>() as usize
    }

    fn validate(&self) -> Result<(), SessionOpenError> {
        let expected = self
            .numel()
            .checked_mul(self.element_size_bytes())
            .ok_or_else(|| SessionOpenError("shape × element-size overflowed".into()))?;
        if expected != self.data.len() {
            return Err(SessionOpenError(format!(
                "RunTensor data length {} doesn't match expected {} (numel {} × element size {})",
                self.data.len(),
                expected,
                self.numel(),
                self.element_size_bytes()
            )));
        }
        Ok(())
    }
}

impl ExecutorchSession {
    /// Construct a session by writing `.pte` bytes to a
    /// temporary file and calling `Module::new` +
    /// `module.load`.  The Rust-native counterpart to the WIT
    /// `runtime::HostSession::load` verb — same wiring, no
    /// wasmtime dependency.
    ///
    /// Sibling to [`Self::open_from_path`] which skips the
    /// tempfile spool when the caller already has the `.pte`
    /// on disk.
    ///
    /// # Errors
    ///
    /// Returns `SessionOpenError` on tempfile creation /
    /// write / sync / `Module::load` failure.  The underlying
    /// ExecuTorch error text is preserved.
    pub fn open(
        program_bytes: &[u8],
        delegate: Option<runtime::Delegate>,
    ) -> Result<Self, SessionOpenError> {
        use std::io::Write;
        let mut tmp = NamedTempFile::new().map_err(|e| {
            SessionOpenError(format!("tempfile creation for .pte spool: {e}"))
        })?;
        tmp.write_all(program_bytes).map_err(|e| {
            SessionOpenError(format!("writing .pte bytes to spool file: {e}"))
        })?;
        tmp.as_file_mut().sync_all().map_err(|e| {
            SessionOpenError(format!("syncing .pte spool file: {e}"))
        })?;
        let path = tmp.path().to_path_buf();
        let backend_opts = backend_options::build_backend_options(delegate)
            .map_err(|e| SessionOpenError(format!("build_backend_options: {e:?}")))?;
        let mut module = Module::new(&path);
        module
            .load(
                Some(executorch::program::ProgramVerification::InternalConsistency),
                backend_opts.as_ref(),
            )
            .map_err(|e| SessionOpenError(format!("Module::load: {e:?}")))?;
        Ok(Self {
            module: Some(module),
            _backing_file: Some(tmp),
            cached_owner: None,
            requested_delegate: delegate,
        })
    }

    /// Execute a method on the loaded program.  The Rust-
    /// native counterpart to the WIT `runtime::HostSession::run`
    /// verb — same wiring, plain-Rust types.
    ///
    /// `method` is typically `"forward"` (the default entry
    /// on most exported .pte files).  `inputs` MUST be in
    /// declared-input order; the ExecuTorch method's own
    /// arity gates any mismatch.
    ///
    /// # Errors
    ///
    /// Returns `SessionOpenError` on:
    /// - Input arity mismatch (module expects N inputs, caller supplied M).
    /// - Malformed `RunTensor` (data length not matching shape × element size).
    /// - `Module::execute` failure (backend rejects op, delegate not found).
    /// - Output EValue that isn't a tensor (rare — some methods
    ///   return scalar / tuple EValues; only tensor outputs are
    ///   supported today).
    pub fn run(
        &mut self,
        method: &str,
        inputs: &[RunTensor],
    ) -> Result<Vec<RunTensor>, SessionOpenError> {
        let module = self.module.as_mut().ok_or_else(|| {
            SessionOpenError("session module missing — invariant broken".into())
        })?;

        // Discover the expected input count from the method's
        // metadata and reject a caller-supplied mismatch.
        let meta = module
            .method_meta(method)
            .map_err(|e| SessionOpenError(format!("method_meta({method}): {e:?}")))?;
        let num_inputs = meta.num_inputs();
        if inputs.len() != num_inputs {
            return Err(SessionOpenError(format!(
                "run({method}): expected {num_inputs} inputs, got {}",
                inputs.len()
            )));
        }

        // Validate each input tensor + build the TypedTensorPtr
        // vec.  Two-phase construction: build the ptrs first,
        // then borrow them into EValues in a second pass so the
        // EValues' lifetimes tie to the ptr Vec.
        let mut tptrs: Vec<crate::native::tensor::TypedTensorPtrPlain> =
            Vec::with_capacity(inputs.len());
        for input in inputs {
            input.validate()?;
            tptrs.push(crate::native::tensor::plain_to_tensor_ptr(input)?);
        }
        let evalues: Vec<executorch::evalue::EValue<'_>> = tptrs
            .iter()
            .map(crate::native::tensor::plain_tensor_ptr_to_evalue)
            .collect();

        // Execute.  Convert outputs back to plain-Rust
        // RunTensors before the ExecuTorch-owned storage is
        // invalidated on the next call.
        let outputs = module
            .execute(method, &evalues)
            .map_err(|e| SessionOpenError(format!("Module::execute({method}): {e:?}")))?;
        let mut result = Vec::with_capacity(outputs.len());
        for (i, ev) in outputs.iter().enumerate() {
            result.push(
                crate::native::tensor::evalue_to_plain(i, ev)
                    .map_err(SessionOpenError)?,
            );
        }
        Ok(result)
    }

    /// Zero-copy path load — the caller supplies a `.pte` on
    /// disk, this constructor calls `Module::new(&path)` +
    /// `module.load` directly.  Skips the tempfile spool
    /// [`Self::open`] requires, so multi-hundred-MiB programs
    /// don't cross the trait boundary as bytes.
    ///
    /// The caller owns the file's lifetime.  ExecuTorch mmaps
    /// the file on `Module::load` and keeps the mapping alive
    /// for the module's lifetime — the file must exist until
    /// this `ExecutorchSession` drops.
    ///
    /// # Errors
    ///
    /// Returns `SessionOpenError` on `Module::load` failure.
    pub fn open_from_path(
        path: &std::path::Path,
        delegate: Option<runtime::Delegate>,
    ) -> Result<Self, SessionOpenError> {
        let backend_opts = backend_options::build_backend_options(delegate)
            .map_err(|e| SessionOpenError(format!("build_backend_options: {e:?}")))?;
        let mut module = Module::new(path);
        module
            .load(
                Some(executorch::program::ProgramVerification::InternalConsistency),
                backend_opts.as_ref(),
            )
            .map_err(|e| {
                SessionOpenError(format!(
                    "Module::load {}: {e:?}",
                    path.display()
                ))
            })?;
        Ok(Self {
            module: Some(module),
            // Caller-owned file — no tempfile to hold onto.
            _backing_file: None,
            cached_owner: None,
            requested_delegate: delegate,
        })
    }
}

pub struct ExecutorchSession {
    /// `Option` so `run` can take `&mut Module` without moving. Put
    /// back before returning; same idiom as `OrtSession::inner` /
    /// `TvmHostSession::inner`.
    pub(super) module: Option<Module<'static>>,
    /// The tempfile backing `module` when this session OWNS its
    /// program (uncached path). `None` when the module was borrowed
    /// from `cached_owner` — the cache entry owns the tempfile in
    /// that case so the mmap stays live for every future cache hit.
    pub(super) _backing_file: Option<NamedTempFile>,
    /// v0.3 cache back-pointer. `Some(entry)` iff `module` was
    /// taken from `entry` on load; on drop the module is returned
    /// to the entry's mutex slot for the next cache hit to reuse.
    /// `None` for legacy uncached loads (no `SessionCache` wired,
    /// or first-load populate that didn't hydrate from cache).
    pub(super) cached_owner: Option<Arc<CachedEntry>>,
    /// The delegate the caller asked for on `load`, kept for
    /// diagnostics only. The actual delegate the program uses is
    /// baked into the .pte's partitioning at export time; this is
    /// a hint the host honored to whatever extent it could.
    #[allow(dead_code)]
    pub(super) requested_delegate: Option<runtime::Delegate>,
}

// ── public linker helper ─────────────────────────────────────────

/// Wrapper the `bindgen!` [`HasData`] layer sees as
/// `Data<'a>`. Bundles the session [`ResourceTable`] with an
/// optional reference to a [`SharedTvmHost`] (Tiered VM — NOT
/// Apache TVM, per the naming discipline in the plan doc). The
/// optional `tvm_host` is `None` for callers that don't need the
/// `load-by-handle` path; on those, `load_by_handle` returns a
/// loud `internal-error` naming the missing wire.
///
/// The lifetime `'a` is the wasmtime borrow of the host state; the
/// wrapper is re-built on every call by the getter fn pointer the
/// linker holds.
pub struct ExecutorchRuntimeCtx<'a> {
    pub table: &'a mut ResourceTable,
    pub tvm_host: Option<&'a SharedTvmHost>,
    /// v0.3 graph-handle retention. `Some(&cache)` opts the
    /// `session::load` path into content-hash caching (see
    /// `session_cache.rs` for the design). `None` preserves the
    /// v0.1/v0.2 spool-to-tempfile-per-load behavior byte-for-
    /// byte — callers who don't need the warm-path speedup pay
    /// no runtime cost for the extra `Option` check.
    ///
    /// The cache itself is `Clone` + `Send + Sync`, so a
    /// consumer typically stores one `SessionCache` on its host
    /// state and passes `Some(&s.cache)` here on every getter
    /// call. See `executorch-native-host/src/native.rs` for the
    /// canonical wiring.
    pub cache: Option<&'a SessionCache>,
}

/// Private marker used to plumb [`ExecutorchRuntimeCtx`] through
/// `bindgen!`'s [`HasData`] layer. Not exposed to consumers — they
/// call [`add_executorch_runtime_to_linker`], which hides the
/// marker.
pub struct ExecutorchRuntimeData;

impl HasData for ExecutorchRuntimeData {
    type Data<'a> = ExecutorchRuntimeCtx<'a>;
}

/// Register `host:executorch-runtime/runtime@0.1.0` on `linker`.
///
/// `getter` is a bare `fn` pointer returning an
/// [`ExecutorchRuntimeCtx`] borrowed from the caller's host state.
/// The wasmtime `HasData` layer requires a fn pointer (no
/// closures / no captures), which is why the ctx carries `Option`
/// rather than being two overloads.
///
/// Common shapes callers write:
/// ```ignore
/// // Legacy — no Tiered VM, no v0.3 session cache. session::
/// // load-by-handle returns a loud internal-error pointing here.
/// fn ctx(s: &mut HostState) -> ExecutorchRuntimeCtx<'_> {
///     ExecutorchRuntimeCtx {
///         table: &mut s.table,
///         tvm_host: None,
///         cache: None,
///     }
/// }
///
/// // v0.3 SessionCache wired — session::load reuses hydrated
/// // `Module`s across calls, keyed by content-hash of the .pte
/// // bytes. See executorch_runtime_native::SessionCache docs +
/// // docs/executorch-adopt-v03-graph-retention.md for the design.
/// fn ctx(s: &mut HostState) -> ExecutorchRuntimeCtx<'_> {
///     ExecutorchRuntimeCtx {
///         table: &mut s.table,
///         tvm_host: None,
///         cache: Some(&s.session_cache),
///     }
/// }
///
/// // Tiered VM enabled — session::load-by-handle reads bytes out
/// // of a tvm-wasm region and spools into Module::load. Composes
/// // with `cache` above (both fields are independent options).
/// fn ctx(s: &mut HostState) -> ExecutorchRuntimeCtx<'_> {
///     ExecutorchRuntimeCtx {
///         table: &mut s.table,
///         tvm_host: Some(&s.tvm_host),
///         cache: Some(&s.session_cache),
///     }
/// }
/// ```
///
/// The `tvm-wasm` (Tiered VM) `SharedTvmHost` here is NOT Apache
/// TVM — see the plan doc's "Naming — read this first" section.
///
/// Mirrors `add_onnx_runtime_to_linker` /
/// `add_tvm_runtime_to_linker` in `wasmos-host-primitives`.
pub fn add_executorch_runtime_to_linker<T: 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> ExecutorchRuntimeCtx<'_>,
) -> wasmtime::Result<()> {
    runtime::add_to_linker::<T, ExecutorchRuntimeData>(linker, getter)
}
