//! Bytes-in / positional-run session — the low-level substrate the
//! `host:tvm-runtime` embedder impl links against.
//!
//! Paired to the WIT interface at
//! `wit-packages/host-tvm-runtime/wit/tvm-runtime.wit` (per
//! `docs/host-tvm-runtime-plan.md`). One [`HostSession`] holds:
//!
//!   - a `tempfile::NamedTempFile` populated with the caller's `.so`
//!     bytes (TVM's `ffi.Module.load_from_file.so` is inherently
//!     filesystem-shaped — the temp-file dance recovers the WIT
//!     "bytes-in" symmetry with `host:onnx-runtime.session::load`);
//!   - the resulting `GraphSession` (dso module + VM module + cached
//!     `main` fn) that per-invocation calls fire against;
//!   - `Arc`'d references to the pinned `libtvm_runtime` + `libtvm_ffi`
//!     dylibs so all sessions share one dlopen (thread-safe, once-per-
//!     process registration of Relax intrinsics is `OnceLock`-guarded
//!     in [`super::tvm::register_relax_intrinsics`]).
//!
//! The API is deliberately narrower than [`super::tvm::LoadedModel`]:
//!
//!   - No `graph-io.json` reads. TVM has no built-in enumeration on a
//!     Module (see `docs/host-tvm-runtime-plan.md` §1); the wasm
//!     provider is authoritative for name↔position mapping.
//!   - No auto-pad, no y_mask-driven truncation. The wasm-side provider
//!     (`crates/inference-provider-tvm/`) owns the shape-generality
//!     reconciliation — the host stays generic (raw TVMFFI + DLPack,
//!     no Inflect vocabulary).
//!   - Inputs and outputs are positional [`GenericTensor`] lists,
//!     matching the Relax VM `main`'s calling convention verbatim.
//!
//! [`super::tvm::LoadedModel`] and [`super::tvm::invoke`] remain intact
//! for the partial-plug path (M7.5 shape); this module is additive.
//! Same crate is the shared substrate for both.

use std::io::Write;
use std::sync::Arc;

use std::collections::HashMap;
use std::sync::Mutex;

use crate::tvm::{
    build_tensor_from_generic, load_tvm_runtime, module_get_function, open_graph,
    register_relax_intrinsics, tensor_from_ffi_handle, GenericInferenceError, GenericTensor,
    GraphSession,
};
use crate::tvm_ffi_sys::{
    any_from_i64, any_from_object, any_from_tensor_obj, object_cell_ptr, Api, TVMFFIAny,
    TVMFFIObjectHandle, TVMFFISeqCell, KTVMFFI_ARRAY, KTVMFFI_STATIC_OBJECT_BEGIN, KTVMFFI_TENSOR,
};

/// One loaded TVM `.so` session. Owns the temp file backing the module
/// bytes, the Relax VM handles, and the pinned TVM runtime dylibs.
///
/// Dropping this releases the graph session (which DecRefs the VM
/// handles) and then the temp file (which unlinks). The FFI dylibs are
/// `Arc`-shared so they stay mapped as long as any other session
/// references them.
// SAFETY: the raw `TVMFFIObjectHandle` (a `*mut c_void`) values
// stored in `named_fns` and reachable through `graph` refer to
// heap objects with atomic reference counts. Handing a
// `HostSession` across threads is safe as long as the object
// isn't mutated concurrently, which every mutation site
// enforces via `&mut self` or the internal `named_fns` mutex.
// The parallel unsafe impls on `GraphSession` + `OpaqueHandle`
// carry the same argument.
unsafe impl Send for HostSession {}
unsafe impl Sync for HostSession {}

pub struct HostSession {
    graph: GraphSession,
    /// Backing temp file for the loaded `.so`, when the module
    /// came in as raw bytes. `ffi.Module.load_from_file.so` only
    /// records the path; TVM does dlopen the file, so it's safe
    /// to keep the tempfile around and unlink it on drop after
    /// the VM module also drops. dlopen keeps the mapping alive
    /// independent of the on-disk file on macOS/Linux, but we
    /// retain the tempfile in case future TVM revisions re-read
    /// the file (e.g. for source hints on failure) — cost is one
    /// small inode.
    ///
    /// `None` when the session was constructed via
    /// [`Self::load_from_path`] — the caller owns that file's
    /// lifetime.
    #[allow(dead_code)]
    tempfile: Option<tempfile::NamedTempFile>,
    /// Pinned TVM runtime dylib. Held for the life of the session —
    /// dlclose while a VM handle is live is UB.
    #[allow(dead_code)]
    tvm_runtime: Arc<libloading::Library>,
    /// Pinned TVM FFI dylib. All `Api` fn pointers borrow this.
    #[allow(dead_code)]
    tvm_ffi_lib: Arc<libloading::Library>,
    ffi: Arc<Api>,
    /// Cache of `vm_module.get_function(name)` results, so
    /// [`Self::call_named`] can amortize the FFI-lookup cost across
    /// repeated invocations of the same graph function (e.g. an MLC
    /// paged-KV decode loop calling `decode` once per token). Each
    /// cached handle carries one owned refcount, released in `Drop`.
    named_fns: Mutex<HashMap<String, TVMFFIObjectHandle>>,
}

impl HostSession {
    /// Load a compiled Relax-VM `.so` from its raw bytes.
    ///
    /// Sequence: dlopen the pinned TVM dylibs (or reuse if a prior
    /// session did — libloading's `Library::new` is safe to call
    /// repeatedly on the same path, and the `OnceLock`-guarded
    /// intrinsic registration only fires once per process), write
    /// `bytes` to a temp file, then feed the path through
    /// [`super::tvm::open_graph`] which runs the four-step Relax VM
    /// bring-up.
    pub fn load(bytes: &[u8]) -> Result<Self, GenericInferenceError> {
        let (tvm_runtime, tvm_ffi_lib) = load_tvm_runtime()
            .map_err(|e| {
                GenericInferenceError::ExecutionFailed(format!(
                    "loading TVM runtime dylibs: {e:#}"
                ))
            })?;
        let ffi = Arc::new(
            Api::from_library(tvm_ffi_lib.clone()).map_err(|e| {
                GenericInferenceError::ExecutionFailed(format!(
                    "wiring libtvm_ffi symbols: {e:#}"
                ))
            })?,
        );
        register_relax_intrinsics(&ffi).map_err(|e| {
            GenericInferenceError::ExecutionFailed(format!(
                "registering Relax runtime intrinsics: {e:#}"
            ))
        })?;

        // TVM's loader takes a path, not bytes. Write to a temp file
        // whose suffix is `.so` — the loader dispatches on the format
        // string we pass, not the extension, but tools inspecting the
        // path (dyld's error output, etc.) rely on the extension.
        let mut tempfile = tempfile::Builder::new()
            .prefix("tvm-module-")
            .suffix(".so")
            .tempfile()
            .map_err(|e| {
                GenericInferenceError::ExecutionFailed(format!(
                    "creating temp file for TVM module bytes: {e}"
                ))
            })?;
        tempfile.write_all(bytes).map_err(|e| {
            GenericInferenceError::ExecutionFailed(format!(
                "writing TVM module bytes to temp file: {e}"
            ))
        })?;
        tempfile.as_file_mut().sync_all().ok();

        let path = tempfile.path().to_path_buf();
        let graph = open_graph(&ffi, &path, tvm_ffi_lib.clone()).map_err(|e| {
            GenericInferenceError::ExecutionFailed(format!(
                "opening Relax VM for temp-file module {}: {e:#}",
                path.display()
            ))
        })?;

        Ok(Self {
            graph,
            tempfile: Some(tempfile),
            tvm_runtime,
            tvm_ffi_lib,
            ffi,
            named_fns: Mutex::new(HashMap::new()),
        })
    }

    /// Load a compiled Relax-VM `.so` directly from a
    /// filesystem path — same wiring as [`Self::load`] but
    /// skips the byte-copy tempfile spool.  The caller owns
    /// the file's lifetime; TVM dlopens it and the mapping
    /// stays live independent of the on-disk file, so the
    /// caller may unlink after this call returns (macOS/Linux
    /// semantics — Windows dlopen holds the file open).
    pub fn load_from_path(path: &std::path::Path) -> Result<Self, GenericInferenceError> {
        let (tvm_runtime, tvm_ffi_lib) = load_tvm_runtime()
            .map_err(|e| {
                GenericInferenceError::ExecutionFailed(format!(
                    "loading TVM runtime dylibs: {e:#}"
                ))
            })?;
        let ffi = Arc::new(
            Api::from_library(tvm_ffi_lib.clone()).map_err(|e| {
                GenericInferenceError::ExecutionFailed(format!(
                    "wiring libtvm_ffi symbols: {e:#}"
                ))
            })?,
        );
        register_relax_intrinsics(&ffi).map_err(|e| {
            GenericInferenceError::ExecutionFailed(format!(
                "registering Relax runtime intrinsics: {e:#}"
            ))
        })?;
        let graph = open_graph(&ffi, path, tvm_ffi_lib.clone()).map_err(|e| {
            GenericInferenceError::ExecutionFailed(format!(
                "opening Relax VM for module {}: {e:#}",
                path.display()
            ))
        })?;
        Ok(Self {
            graph,
            tempfile: None,
            tvm_runtime,
            tvm_ffi_lib,
            ffi,
            named_fns: Mutex::new(HashMap::new()),
        })
    }

    /// Run the compiled `main` function with the given positional
    /// inputs. Returns positional outputs in Relax's declared order
    /// (single Tensor → single-element vec; Tuple → each Tensor in
    /// order).
    ///
    /// No shape reconciliation happens here — inputs must already be
    /// padded to the compiled shapes and outputs are returned exactly
    /// as the VM produced them. The wasm-side provider layers
    /// pad/truncate on top.
    pub fn run(
        &mut self,
        inputs: Vec<GenericTensor>,
    ) -> Result<Vec<GenericTensor>, GenericInferenceError> {
        // SAFETY: `main_fn` is a live TVMFFI Function handle owned by
        // `self.graph`; its refcount is retained until the session drops.
        unsafe { call_positional(&self.ffi, self.graph.main_fn, "main", inputs) }
    }

    /// Call a named function on the VM module.
    ///
    /// Used by non-Relay conventions (MLC-LLM paged KV surfaces
    /// `prefill`, `decode`, `create_kv_cache`, `reset_kv_cache`, ...).
    /// The lookup is cached per name so repeated calls in a decode
    /// loop only pay the FFI cost on the first invocation.
    ///
    /// Returns `UnknownGraph` when the module has no function of that
    /// name — mirrored on the intent-side error mapping in
    /// `cognition-tvm-llm-adapter`.
    pub fn call_named(
        &mut self,
        name: &str,
        inputs: Vec<GenericTensor>,
    ) -> Result<Vec<GenericTensor>, GenericInferenceError> {
        let handle = self.resolve_named(name)?;
        // SAFETY: `handle` is a live TVMFFI Function whose refcount is
        // held by `self.named_fns` for the life of the session.
        unsafe { call_positional(&self.ffi, handle, name, inputs) }
    }

    /// Look up (and cache) a named function on the VM module.
    fn resolve_named(&self, name: &str) -> Result<TVMFFIObjectHandle, GenericInferenceError> {
        let mut guard = self
            .named_fns
            .lock()
            .expect("HostSession::named_fns mutex poisoned");
        if let Some(&handle) = guard.get(name) {
            return Ok(handle);
        }
        // SAFETY: `self.graph.vm_module` is a live Module handle
        // retained by the session; `name` is passed by-value into
        // `module_get_function` which copies it into a CString.
        let handle = unsafe { module_get_function(&self.ffi, self.graph.vm_module, name) }
            .map_err(|e| GenericInferenceError::UnknownGraph(format!("{name}: {e}")))?;
        guard.insert(name.to_string(), handle);
        Ok(handle)
    }

    /// Call a named function with a mixed argument list — Tensors
    /// interleaved with opaque object handles (e.g. MLC's
    /// `paged_attention_kv_cache`). Returns a mirror-shaped list
    /// of outputs.
    ///
    /// Every element of the return list either wraps a tensor
    /// (dense payload copied out of the FFI) or a fresh
    /// [`OpaqueHandle`] (a refcounted wrapper around the returned
    /// TVMFFI object). Dropping the [`OpaqueHandle`] decrements
    /// the refcount; keeping it alive keeps the object live so it
    /// can be threaded into a subsequent `call_named_args` call.
    pub fn call_named_args(
        &mut self,
        name: &str,
        args: Vec<CallArg>,
    ) -> Result<Vec<CallResult>, GenericInferenceError> {
        let handle = self.resolve_named(name)?;
        // SAFETY: `handle` is a live TVMFFI Function refcounted by
        // `self.named_fns`; the argument objects live for the call
        // by being held in `args` (which we take by-value here).
        unsafe { call_positional_args(&self.ffi, handle, name, args) }
    }
}

// ─────────────────────────────────────────────────────────────
// Mixed-argument call API
// ─────────────────────────────────────────────────────────────
//
// TVM MLC modules expose `prefill(input_ids, kv_cache) -> logits`
// where `kv_cache` is a TVMFFI object, not a Tensor. The
// positional-Tensor API (`run`, `call_named`) can't express that.
//
// `CallArg` / `CallResult` carry either variant, and
// `call_positional_args` marshals a mixed list into TVMFFIAny
// slots. Opaque handles round-trip through [`OpaqueHandle`],
// which owns the refcount and drops via `object_decref`.

/// One positional argument to a named graph function.
pub enum CallArg {
    /// A dense tensor input. Marshaled via
    /// `TVMFFITensorFromDLPack`.
    Tensor(GenericTensor),
    /// An opaque object handle — e.g. a KV cache returned from a
    /// prior `create_kv_cache` call. The handle's refcount is
    /// borrowed for the call duration.
    Opaque(OpaqueHandle),
    /// An inline 64-bit integer — for MLC's `create_kv_cache`,
    /// which takes several scalar arguments (max_num_sequence,
    /// page_size, ...). Passed as `KTVMFFI_INT`.
    Int(i64),
}

/// One positional output from a named graph function.
#[derive(Debug)]
pub enum CallResult {
    /// A dense tensor extracted from the return value.
    Tensor(GenericTensor),
    /// An opaque object handle that outlives the call — the
    /// caller keeps it alive to thread into subsequent calls.
    Opaque(OpaqueHandle),
}

/// Refcounted wrapper around a TVMFFI object handle. Owns one
/// strong reference discharged on drop.
///
/// Cloning is deliberately NOT provided — each `OpaqueHandle` maps
/// to one refcount, and the FFI object_incref would need a
/// matching `object_decref` on the clone. Add a manual
/// `try_clone` (which calls `object_incref`) when a use case
/// needs it.
pub struct OpaqueHandle {
    handle: TVMFFIObjectHandle,
    type_index: i32,
    ffi: Arc<Api>,
}

// SAFETY: TVMFFI objects use atomic refcounts. The handle field
// is a raw pointer to a heap-allocated object; passing it across
// threads is safe as long as we don't concurrently mutate the
// object (which we don't — every mutation goes through a call on
// the owning HostSession, which takes `&mut self`).
unsafe impl Send for OpaqueHandle {}
unsafe impl Sync for OpaqueHandle {}

impl std::fmt::Debug for OpaqueHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpaqueHandle")
            .field("type_index", &self.type_index)
            .finish_non_exhaustive()
    }
}

impl OpaqueHandle {
    /// Type index the handle was minted with.
    pub fn type_index(&self) -> i32 {
        self.type_index
    }

    /// Raw handle. Use for read-only inspection; do NOT decref
    /// or duplicate — that's the wrapper's job.
    pub fn raw(&self) -> TVMFFIObjectHandle {
        self.handle
    }

    /// Increment the TVMFFI refcount and return a second wrapper
    /// pointing at the same object. Used to hand a "borrowed"
    /// copy to `call_named_args` while keeping the original
    /// alive for later calls (the KV-cache carry-over pattern).
    ///
    /// Both handles decref on drop; the object's underlying
    /// deleter runs when the last refcount reaches zero.
    pub fn try_incref_clone(&self) -> Self {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` is a live TVMFFI object with a
            // positive refcount (we hold one strong ref); incref
            // is safe as long as the object outlives the call,
            // which is guaranteed while `self` exists.
            unsafe { (self.ffi.object_incref)(self.handle) };
        }
        Self {
            handle: self.handle,
            type_index: self.type_index,
            ffi: Arc::clone(&self.ffi),
        }
    }
}

impl Drop for OpaqueHandle {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: we hold one refcount minted at construction
            // (from a return value's `v_obj`). Discharge it here.
            unsafe { (self.ffi.object_decref)(self.handle) };
        }
    }
}

/// Marshal a mixed argument list + fire `fn_handle`. Mirror of
/// `call_positional`, but the input Any is chosen based on the
/// argument variant, and the return unpacks Tensor / Opaque into
/// [`CallResult`].
///
/// # Safety
///
/// `fn_handle` must be a live TVMFFI Function whose refcount is
/// externally held for the duration of the call.
unsafe fn call_positional_args(
    ffi: &Arc<Api>,
    fn_handle: TVMFFIObjectHandle,
    fn_label: &str,
    args: Vec<CallArg>,
) -> Result<Vec<CallResult>, GenericInferenceError> {
    // For Tensor args we build a fresh Tensor object and MUST
    // decref it after the call regardless of outcome. Opaque args
    // keep their refcount live in the `OpaqueHandle` we borrowed —
    // no decref needed here. Track both lists so cleanup is
    // symmetric.
    let mut tensor_owned: Vec<TVMFFIObjectHandle> = Vec::new();
    let mut any_args: Vec<TVMFFIAny> = Vec::with_capacity(args.len());
    // Keep opaque owners in scope for the duration of the call.
    let mut opaque_kept: Vec<OpaqueHandle> = Vec::new();
    for (i, arg) in args.into_iter().enumerate() {
        match arg {
            CallArg::Tensor(t) => {
                // SAFETY: build_tensor_from_generic manages its own
                // deleter; any error path already frees the box.
                let handle = unsafe { build_tensor_from_generic(ffi, &t) }.map_err(|e| {
                    GenericInferenceError::InvalidInput(format!(
                        "{fn_label}: positional input #{i}: tensor construction failed: {e}"
                    ))
                })?;
                any_args.push(any_from_tensor_obj(handle));
                tensor_owned.push(handle);
            }
            CallArg::Opaque(handle) => {
                any_args.push(any_from_object(handle.handle, handle.type_index));
                opaque_kept.push(handle);
            }
            CallArg::Int(v) => {
                any_args.push(any_from_i64(v));
            }
        }
    }

    // SAFETY: every Any references a live object; the array
    // outlives the call.
    let result_any = unsafe { ffi.call(fn_handle, &mut any_args) }
        .map_err(|msg| GenericInferenceError::ExecutionFailed(format!("TVM VM {fn_label}: {msg}")));

    // Discharge the tensor refcounts regardless of outcome.
    for handle in &tensor_owned {
        // SAFETY: each handle came from TVMFFITensorFromDLPack
        // which minted the refcount; we discharge it here.
        unsafe { (ffi.object_decref)(*handle) };
    }
    // `opaque_kept` drops normally at end of scope — but that
    // would decref each Opaque input, which is WRONG (the caller
    // still owns the KV cache). Explicitly forget them so their
    // Drop doesn't fire; the caller's `OpaqueHandle` stays live.
    for handle in opaque_kept {
        std::mem::forget(handle);
    }
    let result_any = result_any?;

    // Unpack. Same shape as `call_positional` — single value → 1
    // elem, Array → each element — but the element can now be a
    // Tensor OR an Opaque object.
    let mut results: Vec<CallResult> = Vec::new();
    match result_any.type_index {
        n if n == KTVMFFI_TENSOR => {
            let obj = unsafe { result_any.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
            let tensor = unsafe { tensor_from_ffi_handle(obj) }.map_err(|e| {
                GenericInferenceError::ExecutionFailed(format!(
                    "{fn_label}: single-output extract: {e}"
                ))
            })?;
            results.push(CallResult::Tensor(tensor));
            unsafe { (ffi.object_decref)(obj) };
        }
        n if n == KTVMFFI_ARRAY => {
            let arr_obj = unsafe { result_any.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
            let (size, items_ptr) = unsafe {
                let seq = object_cell_ptr::<TVMFFISeqCell>(arr_obj);
                ((*seq).size, (*seq).data as *const TVMFFIAny)
            };
            for i in 0..size {
                let item = unsafe { *items_ptr.offset(i as isize) };
                if item.type_index == KTVMFFI_TENSOR {
                    let obj =
                        unsafe { item.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
                    let tensor = unsafe { tensor_from_ffi_handle(obj) }.map_err(|e| {
                        GenericInferenceError::ExecutionFailed(format!(
                            "{fn_label}: output {i} extract: {e}"
                        ))
                    })?;
                    results.push(CallResult::Tensor(tensor));
                } else if item.type_index >= KTVMFFI_STATIC_OBJECT_BEGIN {
                    // Take ownership: bump the refcount so the
                    // container's decref doesn't invalidate our
                    // handle.
                    let obj =
                        unsafe { item.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
                    unsafe { (ffi.object_incref)(obj) };
                    results.push(CallResult::Opaque(OpaqueHandle {
                        handle: obj,
                        type_index: item.type_index,
                        ffi: Arc::clone(ffi),
                    }));
                } else {
                    unsafe { (ffi.object_decref)(arr_obj) };
                    return Err(GenericInferenceError::ExecutionFailed(format!(
                        "{fn_label}: output {i} type_index {} is neither Tensor nor object",
                        item.type_index
                    )));
                }
            }
            unsafe { (ffi.object_decref)(arr_obj) };
        }
        n if n >= KTVMFFI_STATIC_OBJECT_BEGIN => {
            // A single object return (e.g. create_kv_cache).
            let obj = unsafe { result_any.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
            results.push(CallResult::Opaque(OpaqueHandle {
                handle: obj,
                type_index: result_any.type_index,
                ffi: Arc::clone(ffi),
            }));
        }
        other => {
            return Err(GenericInferenceError::ExecutionFailed(format!(
                "{fn_label}: graph returned unexpected type_index {other}"
            )));
        }
    }

    Ok(results)
}

impl Drop for HostSession {
    fn drop(&mut self) {
        // Release every cached named-function refcount before the
        // GraphSession's Drop releases the VM module. Order does not
        // strictly matter (each handle carries an independent strong
        // ref), but keeping it explicit avoids surprises if TVM
        // internals ever change to bind function bodies to the module
        // by weak reference.
        if let Ok(mut guard) = self.named_fns.lock() {
            for (_name, handle) in guard.drain() {
                if !handle.is_null() {
                    // SAFETY: each handle came from `module_get_function`
                    // with one owned refcount that we discharge here.
                    unsafe { (self.ffi.object_decref)(handle) };
                }
            }
        }
    }
}

/// Marshal `inputs` into TVMFFI Tensors, fire `fn_handle`, and unpack
/// the return (single Tensor → 1-elem vec; Array of Tensors → each in
/// order). Used by both `run` (which pins `main_fn`) and `call_named`.
///
/// `fn_label` is only used to format error messages.
///
/// # Safety
///
/// `fn_handle` must be a live TVMFFI Function whose refcount is held
/// externally for the duration of the call.
unsafe fn call_positional(
    ffi: &Arc<Api>,
    fn_handle: TVMFFIObjectHandle,
    fn_label: &str,
    inputs: Vec<GenericTensor>,
) -> Result<Vec<GenericTensor>, GenericInferenceError> {
    // Build TVMFFI Tensor object handles for each input. Storage
    // ownership passes to the Tensors via TVMFFITensorFromDLPack; we
    // DecRef the objects (which run the deleter on each backing buffer)
    // after the call returns regardless of outcome.
    let mut tensor_handles: Vec<TVMFFIObjectHandle> = Vec::with_capacity(inputs.len());
    for (i, tensor) in inputs.iter().enumerate() {
        // SAFETY: build_tensor_from_generic manages its own deleter;
        // any error path already frees the box before returning.
        let handle = unsafe { build_tensor_from_generic(ffi, tensor) }.map_err(|e| {
            GenericInferenceError::InvalidInput(format!(
                "{fn_label}: positional input #{i}: tensor construction failed: {e}"
            ))
        })?;
        tensor_handles.push(handle);
    }

    // Build the AnyView args and fire the call.
    let mut args: Vec<TVMFFIAny> = tensor_handles
        .iter()
        .copied()
        .map(any_from_tensor_obj)
        .collect();
    // SAFETY: each Any references a live Tensor object; the array
    // outlives the call.
    let result_any = unsafe { ffi.call(fn_handle, &mut args) }
        .map_err(|msg| GenericInferenceError::ExecutionFailed(format!("TVM VM {fn_label}: {msg}")));

    for handle in &tensor_handles {
        // SAFETY: each handle was returned by TVMFFITensorFromDLPack
        // which increments the refcount; we discharge it.
        unsafe { (ffi.object_decref)(*handle) };
    }
    let result_any = result_any?;

    let mut output_tensors: Vec<GenericTensor> = Vec::new();
    // SAFETY: extraction touches raw memory owned by the FFI object.
    // We DecRef the container immediately after copying data out.
    match result_any.type_index {
        n if n == KTVMFFI_TENSOR => {
            let obj = unsafe { result_any.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
            let tensor = unsafe { tensor_from_ffi_handle(obj) }.map_err(|e| {
                GenericInferenceError::ExecutionFailed(format!(
                    "{fn_label}: single-output extract: {e}"
                ))
            })?;
            output_tensors.push(tensor);
            unsafe { (ffi.object_decref)(obj) };
        }
        n if n == KTVMFFI_ARRAY => {
            let arr_obj = unsafe { result_any.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
            let (size, items_ptr) = unsafe {
                let seq = object_cell_ptr::<TVMFFISeqCell>(arr_obj);
                ((*seq).size, (*seq).data as *const TVMFFIAny)
            };
            for i in 0..size {
                let item = unsafe { *items_ptr.offset(i as isize) };
                if item.type_index != KTVMFFI_TENSOR {
                    unsafe { (ffi.object_decref)(arr_obj) };
                    return Err(GenericInferenceError::ExecutionFailed(format!(
                        "{fn_label}: output {i} type_index {} is not Tensor",
                        item.type_index
                    )));
                }
                let obj = unsafe { item.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
                let tensor = unsafe { tensor_from_ffi_handle(obj) }.map_err(|e| {
                    GenericInferenceError::ExecutionFailed(format!(
                        "{fn_label}: output {i} extract: {e}"
                    ))
                })?;
                output_tensors.push(tensor);
            }
            unsafe { (ffi.object_decref)(arr_obj) };
        }
        other => {
            return Err(GenericInferenceError::ExecutionFailed(format!(
                "{fn_label}: graph returned unexpected type_index {other} (want Tensor or Array)"
            )));
        }
    }

    Ok(output_tensors)
}
