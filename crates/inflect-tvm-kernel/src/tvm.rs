//! Native TVM driver behind `tegmentum:ai/inference`. Paralleling
//! `inflect-ort-kernel/src/onnx.rs` — same public types, same
//! `LoadedModel` shape, same `invoke` signature.
//!
//! A model bundle for TVM is
//! `{ encoder.so, decoder.so, config.json }` + `graph-io.json`. Each
//! `.so` is a Relax VM shared library produced by
//! `scripts/tvm_compile.py`.
//!
//! ## Native TVMFFI invocation (Milestone 9 §5 followup #2)
//!
//! `invoke` calls `libtvm_ffi`'s C ABI directly:
//!
//!   1. `ffi.Module.load_from_file.so` loads the DSO module.
//!   2. `vm_load_executable` promotes it to a Relax VM Module.
//!   3. `vm_initialization(kDLCPU, 0, POOLED_ALLOCATOR)` sets up the VM.
//!   4. Per invocation: `main(*inputs)` runs the compiled graph.
//!
//! The four handles above are cached per graph in
//! [`GraphSession`] and reused across invocations — the per-invoke cost
//! is one `TVMFFIFunctionCall` plus a small handful of `DLManagedTensor`
//! constructions. bindgen against `tvm/ffi/c_api.h` at build time
//! provides the type layouts; symbols are resolved via `libloading`
//! against the pinned `libtvm_ffi.dylib` (see `load_tvm_runtime`).
//!
//! Encoder unblock (bug 3, apache/tvm#20064) happens at the ONNX layer
//! via `scripts/patch_encoder.py` before `tvm_compile.py` hands the
//! graph to the Relax frontend — see `docs/milestone-9-completion.md`'s
//! 2026-07-28 update.
//!
//! ## Shape-generality reconciliation
//!
//! The compiled bundle is shape-agnostic: encoder is compiled at
//! `tokens=[1, MAX_TOKENS]`, decoder at `y_mask=[1, 1, MAX_FRAMES]`.
//! Guest inputs at runtime are strictly shorter or equal along the
//! variable axis. Two transforms live at this seam (identical rules
//! as `scripts/tvm_infer.py`):
//!
//!   - **Auto-pad**: zero-pad each input up to its compiled shape
//!     before handing off to the VM.
//!   - **Encoder output truncation**: after running the encoder, sum
//!     `y_mask` to find `actual_frames`, then truncate every encoder
//!     output whose last axis matches the compiled frame axis down to
//!     `actual_frames`. Guest sees ORT-native shapes and its seeded
//!     RNG advances identically.
//!   - **Decoder waveform truncation**: after running the decoder,
//!     the waveform length equals `frame_count * hop`; slice down to
//!     `actual_frames * hop`.
//!
//! ## Subprocess fallback
//!
//! Setting `INFLECT_TVM_FORCE_SUBPROCESS=1` routes `invoke` through the
//! historical `scripts/tvm_infer.py` subprocess bridge (base64-in-JSON
//! over stdin/stdout, ~250ms/invocation). Retained as an escape hatch
//! while the FFI path bakes in — the semantic contract is identical.
//!
//! ## Runtime dylib
//!
//! `libtvm_runtime.dylib` and `libtvm_ffi.dylib` are dlopen'd at
//! `LoadedModel::load_from_dir`. Both are held in `Arc<Library>` and
//! the FFI symbol pointers (see `tvm_ffi_sys::Api`) borrow the ffi
//! handle — dropping the runtime while an invocation is live is
//! undefined behavior, so the two live at `LoadedModel` scope for the
//! full session.

use std::collections::HashMap;
use std::ffi::CString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use anyhow::{Context, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::tvm_ffi_sys::{
    self, any_from_c_str, any_from_i64, any_from_tensor_obj, object_cell_ptr, Api, DLDataType,
    DLDevice, DLManagedTensor, DLTensor, TVMFFIAny, TVMFFIByteArray, TVMFFIObjectHandle,
    TVMFFISeqCell, KDL_CPU, KDL_FLOAT, KDL_INT, KTVMFFI_ARRAY, KTVMFFI_TENSOR,
};

/// A single tensor payload as it crosses the inference seam. Mirrors
/// the WIT `variant tensor-data`. Byte-identical to
/// `inflect-ort-kernel::TensorPayload` so callers see one type.
#[derive(Debug, Clone)]
pub enum TensorPayload {
    Float32(Vec<f32>),
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
}

/// A tensor: shape + typed payload. Same shape as the ORT kernel's.
#[derive(Debug, Clone)]
pub struct GenericTensor {
    pub shape: Vec<u32>,
    pub data: TensorPayload,
}

/// A named tensor for `invoke` inputs and outputs.
#[derive(Debug, Clone)]
pub struct GenericNamedTensor {
    pub name: String,
    pub value: GenericTensor,
}

/// Errors from the generic inference interface. Mirrors the WIT
/// `inference-error`. Same variant set as the ORT kernel's — the
/// embedder's mapping is one-to-one.
#[derive(Debug, Clone)]
pub enum GenericInferenceError {
    ModelNotFound(String),
    UnknownGraph(String),
    InvalidInput(String),
    ExecutionFailed(String),
    Unsupported(String),
}

/// One loaded model: encoder + decoder Relax VM shared libraries plus
/// the raw `config.json` bytes served by `metadata("config.json")`.
pub struct LoadedModel {
    /// Graph name → live Relax VM session. Keys are
    /// `["encoder", "decoder"]`, matching `graphs()`.
    pub sessions: HashMap<String, GraphSession>,
    pub config_bytes: Vec<u8>,
    /// Directory the model was loaded from — recorded for logging only.
    pub source_dir: PathBuf,
    /// The pinned TVM runtime dylib (`libtvm_runtime.dylib` on macOS,
    /// `libtvm_runtime.so` on Linux). Held for the life of the
    /// `LoadedModel` — dlclose'ing while a Relax VM handle is live is
    /// undefined behavior.
    #[allow(dead_code)]
    tvm_runtime: Arc<libloading::Library>,
    /// The pinned TVM FFI dylib. All `Api` fn pointers borrow this; it
    /// must outlive every `GraphSession`.
    #[allow(dead_code)]
    tvm_ffi_lib: Arc<libloading::Library>,
    /// Resolved FFI symbol table. Cheap to clone (it's `Arc`'d
    /// implicitly through the library handle it holds — see
    /// `tvm_ffi_sys`).
    ffi: Arc<Api>,
}

/// One graph's live handles. `dso_module` is the raw `.so` module,
/// `vm_module` is the VM promotion, `main_fn` is the cached `main`
/// function handle. Each `TVMFFIObjectHandle` here carries one strong
/// reference count that is released in `Drop`.
///
/// Held-alive invariant: `main_fn` references code in the VM's
/// executable, which references code in `dso_module`. Ref-counts
/// enforce the order, but we drop them explicitly in the same order
/// for clarity: `main_fn` → `vm_module` → `dso_module`.
pub struct GraphSession {
    pub(crate) dso_module: TVMFFIObjectHandle,
    pub(crate) vm_module: TVMFFIObjectHandle,
    pub(crate) main_fn: TVMFFIObjectHandle,
    pub(crate) ffi: Arc<Api>,
    /// Kept so `Drop` doesn't race with LoadedModel dropping the ffi
    /// dylib. `Arc<Library>` guarantees the fn pointers stay valid.
    #[allow(dead_code)]
    pub(crate) _ffi_lib: Arc<libloading::Library>,
}

// SAFETY: TVMFFI handles are heap objects with atomic reference counts.
// The Relax VM stores them behind atomic-ref-count pointers so
// transferring them across threads (i.e. tokio's blocking pool)
// preserves the same guarantees. We do not mutate a session
// concurrently from multiple threads — `invoke` takes `&mut LoadedModel`.
unsafe impl Send for GraphSession {}
unsafe impl Sync for GraphSession {}

impl Drop for GraphSession {
    fn drop(&mut self) {
        // Release strong refs. Order matters only in that we should not
        // let leaks accumulate — the ref counts themselves handle the
        // C++-side dependency chain (dso -> vm -> main).
        // SAFETY: each handle came from a `TVMFFIFunctionCall` or global
        // lookup that returned it with an owned refcount; we discharge
        // exactly one here.
        unsafe {
            if !self.main_fn.is_null() {
                (self.ffi.object_decref)(self.main_fn);
            }
            if !self.vm_module.is_null() {
                (self.ffi.object_decref)(self.vm_module);
            }
            if !self.dso_module.is_null() {
                (self.ffi.object_decref)(self.dso_module);
            }
        }
    }
}

impl LoadedModel {
    /// Loads `encoder.so`, `decoder.so`, and `config.json` from
    /// `model_dir`. `config.json` is required; each `.so` is optional
    /// (missing ones get logged and simply won't appear in `sessions`,
    /// so subsequent `invoke("<missing>", ...)` returns `UnknownGraph`).
    pub fn load_from_dir(model_dir: &Path) -> Result<Self> {
        let config_bytes = std::fs::read(model_dir.join("config.json"))
            .with_context(|| format!("reading config.json in {}", model_dir.display()))?;

        let (tvm_runtime, tvm_ffi_lib) = load_tvm_runtime().context("locating TVM runtime dylib")?;

        let ffi = Arc::new(
            Api::from_library(tvm_ffi_lib.clone()).context("wiring libtvm_ffi symbols")?,
        );
        register_relax_intrinsics(&ffi).context("registering Relax runtime intrinsics")?;

        let mut sessions = HashMap::new();
        for name in ["encoder", "decoder"] {
            let so_path = model_dir.join(format!("{name}.so"));
            if !so_path.exists() {
                eprintln!(
                    "inflect-tvm-kernel: {} not present in {}; \
                     graph '{name}' will report UnknownGraph on invoke",
                    so_path.file_name().and_then(|s| s.to_str()).unwrap_or("?"),
                    model_dir.display()
                );
                continue;
            }
            let session = open_graph(&ffi, &so_path, tvm_ffi_lib.clone())
                .with_context(|| format!("opening Relax VM for {}", so_path.display()))?;
            sessions.insert(name.to_string(), session);
        }

        Ok(Self {
            sessions,
            config_bytes,
            source_dir: model_dir.to_path_buf(),
            tvm_runtime,
            tvm_ffi_lib,
            ffi,
        })
    }

    /// Graphs this bundle exposes. Hardcoded to Inflect's two — same
    /// shape as the ORT kernel's `LoadedModel::graphs`.
    pub fn graphs(&self) -> Vec<String> {
        vec!["encoder".to_string(), "decoder".to_string()]
    }

    /// Names of the inputs the named session declares, in the
    /// positional order the Relax VM's `main` expects. Sourced from
    /// `graph-io.json` in the model dir.
    pub fn input_names(&self, graph: &str) -> Result<Vec<String>, GenericInferenceError> {
        if !self.sessions.contains_key(graph) {
            return Err(GenericInferenceError::UnknownGraph(graph.to_string()));
        }
        Ok(load_graph_io(&self.source_dir)
            .and_then(|g| {
                g.get(graph)
                    .map(|io| io.inputs.iter().map(|i| i.name.clone()).collect())
            })
            .unwrap_or_default())
    }

    /// Metadata blob by key. Milestone 5 knows only `"config.json"`.
    /// Same as the ORT kernel.
    pub fn metadata(&self, key: &str) -> Option<Vec<u8>> {
        if key == "config.json" {
            Some(self.config_bytes.clone())
        } else {
            None
        }
    }
}

/// Open a graph's `.so` and stand up a Relax VM session on it.
///
/// Sequence — mirrors `tvm.relax.VirtualMachine.__init__`:
///
///   1. Call the global `ffi.Module.load_from_file.so` with the `.so`
///      path → get a DSO module handle.
///   2. Look up `vm_load_executable` on the DSO module → call it → get
///      the VM module handle.
///   3. Look up `vm_initialization` on the VM module → call it with
///      the CPU device args `(kDLCPU=1, device_id=0, POOLED=2)`.
///   4. Look up `main` on the VM module — this is what per-invocation
///      calls will fire.
pub(crate) fn open_graph(
    ffi: &Arc<Api>,
    so_path: &Path,
    ffi_lib: Arc<libloading::Library>,
) -> Result<GraphSession> {
    // SAFETY: all FFI calls here follow the c_api.h contract. Every
    // handle we open is DecRef'd in the returned session's Drop.
    unsafe {
        // Step 1: load .so via `ffi.Module.load_from_file.so`.
        let loader_handle = ffi
            .get_global_function("ffi.Module.load_from_file.so")
            .map_err(|e| anyhow::anyhow!("resolve ffi.Module.load_from_file.so: {e}"))?;
        let path_str = so_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("model path is not UTF-8: {}", so_path.display()))?;
        let path_c = CString::new(path_str)
            .with_context(|| format!("path contains NUL: {}", so_path.display()))?;
        // The loader is registered with the signature
        //   (String file_name, String format) -> Module
        // (see tvm_ffi/src/ffi/extra/module.cc). Passing raw C-strings
        // is honored by the FFI's type traits (kTVMFFIRawStr) —
        // internal String promotion happens on entry.
        let format_c = CString::new("so").unwrap();
        let mut args = [
            any_from_c_str(path_c.as_ptr()),
            any_from_c_str(format_c.as_ptr()),
        ];
        let result = ffi
            .call(loader_handle, &mut args)
            .map_err(|e| anyhow::anyhow!("loader call for {}: {e}", so_path.display()))?;
        (ffi.object_decref)(loader_handle);

        if object_expect(&result, KTVMFFI_MODULE_TYPE).is_none() {
            // Any type carries the module through v_obj.
            return Err(anyhow::anyhow!(
                "loader returned type_index {} for {}, expected Module",
                result.type_index,
                so_path.display()
            ));
        }
        let dso_module = result.__bindgen_anon_2.v_obj as TVMFFIObjectHandle;

        // Step 2: promote DSO to VM.
        let vm_loader = module_get_function(ffi, dso_module, "vm_load_executable")
            .map_err(|e| anyhow::anyhow!("get vm_load_executable: {e}"))?;
        let mut empty: [TVMFFIAny; 0] = [];
        let vm_result = ffi
            .call(vm_loader, &mut empty)
            .map_err(|e| anyhow::anyhow!("call vm_load_executable: {e}"))?;
        (ffi.object_decref)(vm_loader);
        if vm_result.type_index != KTVMFFI_MODULE_TYPE {
            (ffi.object_decref)(dso_module);
            return Err(anyhow::anyhow!(
                "vm_load_executable returned type_index {}, expected Module",
                vm_result.type_index
            ));
        }
        let vm_module = vm_result.__bindgen_anon_2.v_obj as TVMFFIObjectHandle;

        // Step 3: initialize the VM for CPU / pooled allocator.
        // Matches `vm._setup_device(tvm.cpu())` — one device tuple.
        let vm_init = module_get_function(ffi, vm_module, "vm_initialization")
            .map_err(|e| anyhow::anyhow!("get vm_initialization: {e}"))?;
        // Args: (device_type=kDLCPU=1, device_id=0, alloc_type=POOLED=2)
        // Pooled matches Python default; naive is 1.
        let mut init_args = [
            any_from_i64(KDL_CPU as i64),
            any_from_i64(0),
            any_from_i64(2),
        ];
        let init_result = ffi
            .call(vm_init, &mut init_args)
            .map_err(|e| anyhow::anyhow!("call vm_initialization: {e}"))?;
        (ffi.object_decref)(vm_init);
        // vm_initialization returns None — nothing to hold on to.
        // Guard against object returns just in case:
        if init_result.type_index >= tvm_ffi_sys::KTVMFFI_STR {
            (ffi.object_decref)(init_result.__bindgen_anon_2.v_obj as TVMFFIObjectHandle);
        }

        // Step 4: cache main.
        let main_fn = module_get_function(ffi, vm_module, "main")
            .map_err(|e| anyhow::anyhow!("get main: {e}"))?;

        Ok(GraphSession {
            dso_module,
            vm_module,
            main_fn,
            ffi: ffi.clone(),
            _ffi_lib: ffi_lib,
        })
    }
}

/// Convenience: call `ffi.ModuleGetFunction(module, name, query_imports=false)`
/// and return the resulting Function handle with one owned refcount.
///
/// # Safety
///
/// `module` must be a valid Module handle. `name` must be a UTF-8
/// symbol name defined on that module.
pub(crate) unsafe fn module_get_function(
    ffi: &Api,
    module: TVMFFIObjectHandle,
    name: &str,
) -> Result<TVMFFIObjectHandle, String> {
    // Cached once per graph so lookup cost is amortized.
    static GETTER_NAME: &str = "ffi.ModuleGetFunction";
    let getter = unsafe { ffi.get_global_function(GETTER_NAME) }?;
    let name_c = CString::new(name).map_err(|e| format!("NUL in fn name '{name}': {e}"))?;
    let mut args = [
        TVMFFIAny {
            type_index: KTVMFFI_MODULE_TYPE,
            __bindgen_anon_1: tvm_ffi_sys::bindings::TVMFFIAny__bindgen_ty_1 { zero_padding: 0 },
            __bindgen_anon_2: tvm_ffi_sys::bindings::TVMFFIAny__bindgen_ty_2 {
                v_obj: module as *mut tvm_ffi_sys::TVMFFIObject,
            },
        },
        any_from_c_str(name_c.as_ptr()),
        any_from_i64(0),
    ];
    let result = unsafe { ffi.call(getter, &mut args) }?;
    unsafe { (ffi.object_decref)(getter) };
    // A function is expected. `None` type index means the module didn't
    // declare that name.
    if result.type_index == tvm_ffi_sys::KTVMFFI_NONE {
        return Err(format!("module has no function '{name}'"));
    }
    if result.type_index != tvm_ffi_sys::KTVMFFI_FUNCTION {
        return Err(format!(
            "module.get_function('{name}') returned type_index {}, expected Function",
            result.type_index
        ));
    }
    Ok(unsafe { result.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle)
}

const KTVMFFI_MODULE_TYPE: i32 = tvm_ffi_sys::KTVMFFI_MODULE;

/// Sanity check that `result.type_index == expected`, for logging.
fn object_expect(result: &TVMFFIAny, expected: i32) -> Option<()> {
    if result.type_index == expected {
        Some(())
    } else {
        None
    }
}

/// Locate the pinned TVM dylibs and dlopen them:
///
///   - `libtvm_ffi` — the C ABI runtime `libtvm_runtime` links against
///     under `@rpath`. Loading this first primes dyld's already-loaded
///     table.
///   - `libtvm_runtime` — TVM's core runtime (VM builtins, device
///     APIs, memory allocators).
///   - `libtvm_compiler` — carries the Relax runtime intrinsics
///     (`relax.run.shape_to_tensor` and friends) via `TVM_FFI_STATIC_INIT_BLOCK`
///     constructors. Absent this, the Relax VM aborts when the
///     compiled graph tries to lower a runtime shape lookup.
///     Not strictly required for compilation, but the pip wheel names
///     the file `libtvm_compiler`. Python's `tvm.base` loads it
///     RTLD_LOCAL — same reason we do here.
///
/// Returns the runtime handle (retained for the life of `LoadedModel`)
/// and the ffi handle (retained + used as the symbol table for
/// [`tvm_ffi_sys::Api`]).
pub fn load_tvm_runtime() -> Result<(Arc<libloading::Library>, Arc<libloading::Library>)> {
    // Load libtvm_ffi first — libtvm_runtime references it via
    // `@rpath/libtvm_ffi.dylib`, and macOS's dyld looks up an already-
    // loaded dylib by name before searching the rpath.
    let ffi = try_load(&candidates_for("libtvm_ffi", "tvm_ffi"))
        .context("loading libtvm_ffi (required by libtvm_runtime)")?;

    let runtime = try_load(&candidates_for("libtvm_runtime", "tvm"))
        .context("loading libtvm_runtime")?;

    Ok((runtime, ffi))
}

/// Register the Relax runtime intrinsics that the compiled encoder
/// calls at runtime. In the pip-wheel Python distribution these are
/// registered from Python (see `tvm/relax/op/base.py`), so a bare
/// dlopen of the TVM dylibs leaves the FFI global registry without
/// them. Missing `relax.run.shape_to_tensor` is fatal at
/// `vm_initialization` time.
///
/// We register a Rust-native equivalent that takes a `tvm_ffi.Shape`
/// argument (an object header + `TVMFFIShapeCell`) and returns an
/// `int64[N]` Tensor holding the same values — bit-identical semantics
/// to the Python implementation.
///
/// Idempotent: guarded by a `Once` so the registration fires exactly
/// once per process, no matter how many `LoadedModel`s spin up.
pub(crate) fn register_relax_intrinsics(ffi: &Arc<Api>) -> Result<()> {
    use std::sync::OnceLock;
    // Persist the outcome across calls. `Ok(())` on first success;
    // `Err(_)` if that first attempt failed. Downstream calls just
    // read the memoized result.
    static RESULT: OnceLock<Result<(), String>> = OnceLock::new();

    let outcome = RESULT.get_or_init(|| {
        // SAFETY: registration happens exactly once (OnceLock) and
        // takes the current-thread FFI, which is race-free.
        unsafe { register_shape_to_tensor(ffi) }.map_err(|e| e.to_string())
    });
    match outcome {
        Ok(()) => Ok(()),
        Err(msg) => anyhow::bail!("registering relax.run.shape_to_tensor: {msg}"),
    }
}

/// Register `relax.run.shape_to_tensor` — the Rust mirror of
/// `tvm.relax.op.base.relax_shape_to_tensor` in Python.
///
/// Signature per Python:
/// ```text
/// relax.run.shape_to_tensor(shape: tvm_ffi.Shape) -> tvm.runtime.Tensor
/// ```
///
/// The returned Tensor is 1-D int64 with the shape values as
/// elements.
///
/// # Safety
///
/// Modifies the global TVM FFI registry. Only called from
/// [`register_relax_intrinsics`], which is `Once`-gated.
unsafe fn register_shape_to_tensor(ffi: &Arc<Api>) -> Result<()> {
    // Pass the Api handle as the callback's `self` — the callback needs
    // it to fabricate the output Tensor. Leaks the Arc into a
    // permanent, process-lifetime allocation: the deleter is null so
    // it never gets reclaimed, which matches the process-lifetime
    // scope of the global registration.
    let self_ptr = Arc::into_raw(ffi.clone()) as *mut std::ffi::c_void;
    let mut out: TVMFFIObjectHandle = std::ptr::null_mut();
    // SAFETY: `shape_to_tensor_safe_call` matches TVMFFISafeCallType;
    // `self_ptr` is a valid `*const Api` reachable for the lifetime of
    // the registered function.
    let rc = unsafe { (ffi.function_create)(self_ptr, shape_to_tensor_safe_call, None, &mut out) };
    if rc != 0 {
        anyhow::bail!("TVMFFIFunctionCreate rc={rc}");
    }
    let name = b"relax.run.shape_to_tensor";
    let arr = TVMFFIByteArray {
        data: name.as_ptr() as *const _,
        size: name.len(),
    };
    // Allow override so a subsequent Python `import tvm` in the same
    // process (e.g. mixed test) doesn't clash — mirrors Python's
    // `register_global_func(..., override=True)` idiom.
    let rc = unsafe { (ffi.function_set_global)(&arr, out, 1) };
    if rc != 0 {
        anyhow::bail!("TVMFFIFunctionSetGlobal(relax.run.shape_to_tensor) rc={rc}");
    }
    // The registry now owns a strong ref; discharge ours.
    unsafe { (ffi.object_decref)(out) };
    Ok(())
}

/// C-side callback backing `relax.run.shape_to_tensor`. Reads the sole
/// Shape argument, allocates an int64 Tensor with the shape values as
/// elements, and stores it into `result`.
///
/// # Safety
///
/// Called by TVM's FFI machinery on each `relax.run.shape_to_tensor`
/// invocation. Contract:
///   - `handle` is the `self` we passed to `TVMFFIFunctionCreate` (a
///     `*const Api`).
///   - `args`/`num_args` obey C conventions; we validate `num_args==1`
///     and that arg 0 is a Shape (`kTVMFFIShape = 69`).
///   - `result->type_index` was initialized to `kTVMFFINone` by the
///     caller (per the c_api.h contract).
///   - On error we set the raised error via `TVMFFIErrorSetRaisedFromCStr`
///     and return -1.
unsafe extern "C" fn shape_to_tensor_safe_call(
    handle: *mut std::ffi::c_void,
    args: *const TVMFFIAny,
    num_args: i32,
    result: *mut TVMFFIAny,
) -> i32 {
    // SAFETY: TVM calls into us with valid ptrs.
    let ffi: &Api = unsafe { &*(handle as *const Api) };

    if num_args != 1 {
        let msg = CString::new(format!(
            "relax.run.shape_to_tensor: expected 1 arg, got {num_args}"
        ))
        .unwrap();
        let kind = CString::new("TypeError").unwrap();
        unsafe { (ffi.error_set_raised_from_c_str)(kind.as_ptr(), msg.as_ptr()) };
        return -1;
    }
    let arg = unsafe { *args };
    // Shape has type_index = kTVMFFIShape = 69.
    if arg.type_index != 69 {
        let msg = CString::new(format!(
            "relax.run.shape_to_tensor: arg 0 type_index {} not a Shape",
            arg.type_index
        ))
        .unwrap();
        let kind = CString::new("TypeError").unwrap();
        unsafe { (ffi.error_set_raised_from_c_str)(kind.as_ptr(), msg.as_ptr()) };
        return -1;
    }
    let shape_obj = unsafe { arg.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
    // Shape layout = TVMFFIObject header + TVMFFIShapeCell = { i64*, size_t }.
    let cell =
        unsafe { object_cell_ptr::<tvm_ffi_sys::bindings::TVMFFIShapeCell>(shape_obj) };
    let (data_ptr, size) = unsafe { ((*cell).data, (*cell).size) };
    let values: Vec<i64> =
        unsafe { std::slice::from_raw_parts(data_ptr, size) }.to_vec();

    // Build a rank-1 int64 Tensor via DLPack. Same builder used for
    // user inputs — reuse `build_tensor_from_generic`.
    let tensor = GenericTensor {
        shape: vec![size as u32],
        data: TensorPayload::Int64(values),
    };
    let handle_res = unsafe { build_tensor_from_generic(ffi, &tensor) };
    match handle_res {
        Ok(h) => {
            unsafe {
                (*result).type_index = KTVMFFI_TENSOR;
                (*result).__bindgen_anon_1 =
                    tvm_ffi_sys::bindings::TVMFFIAny__bindgen_ty_1 { zero_padding: 0 };
                (*result).__bindgen_anon_2 =
                    tvm_ffi_sys::bindings::TVMFFIAny__bindgen_ty_2 {
                        v_obj: h as *mut tvm_ffi_sys::TVMFFIObject,
                    };
            }
            0
        }
        Err(e) => {
            let msg = CString::new(e).unwrap_or_else(|_| CString::new("bad").unwrap());
            let kind = CString::new("RuntimeError").unwrap();
            unsafe { (ffi.error_set_raised_from_c_str)(kind.as_ptr(), msg.as_ptr()) };
            -1
        }
    }
}

fn candidates_for(stem: &str, pip_pkg: &str) -> Vec<PathBuf> {
    let (dylib, ext) = if cfg!(target_os = "macos") {
        (format!("{stem}.dylib"), "dylib")
    } else if cfg!(target_os = "windows") {
        (format!("{}.dll", stem.trim_start_matches("lib")), "dll")
    } else {
        (format!("{stem}.so"), "so")
    };

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("TVM_LIB_DIR") {
        candidates.push(PathBuf::from(&dir).join(&dylib));
    }
    if let Ok(home) = std::env::var("TVM_HOME") {
        candidates.push(PathBuf::from(&home).join("build").join(&dylib));
        candidates.push(PathBuf::from(&home).join("lib").join(&dylib));
    }
    for py_ver in ["3.13", "3.12", "3.11", "3.10", "3.9"] {
        candidates.push(PathBuf::from(format!(
            "/Library/Frameworks/Python.framework/Versions/{py_ver}/\
             lib/python{py_ver}/site-packages/{pip_pkg}/lib/{dylib}"
        )));
    }
    candidates.push(PathBuf::from(&dylib));
    let _ = ext;
    candidates
}

fn try_load(candidates: &[PathBuf]) -> Result<Arc<libloading::Library>> {
    let mut errors = Vec::new();
    for candidate in candidates {
        // RTLD_GLOBAL | RTLD_NOW so libtvm_runtime's symbols land in the
        // flat namespace. TVM's own `ffi.Module.load_from_file.so` does
        // an internal `dlopen` on the module `.so`; that module needs to
        // resolve `_TVMFFIErrorSetRaisedFromCStrParts` and siblings from
        // libtvm_runtime. Without RTLD_GLOBAL the runtime's symbols are
        // local to inflect-tvm-kernel's Arc<Library>, invisible to the
        // module load. Python's tvm.base uses RTLD_GLOBAL for the same
        // reason (see cpython ctypes docs). libloading's default is
        // RTLD_LOCAL.
        //
        // Non-macOS platforms follow the same discipline — RTLD_GLOBAL
        // is portable across Linux + macOS.
        #[cfg(unix)]
        let result = unsafe {
            use libloading::os::unix::{Library as UnixLib, RTLD_GLOBAL, RTLD_NOW};
            UnixLib::open(Some(candidate), RTLD_GLOBAL | RTLD_NOW).map(libloading::Library::from)
        };
        #[cfg(not(unix))]
        let result = unsafe { libloading::Library::new(candidate) };

        match result {
            Ok(lib) => return Ok(Arc::new(lib)),
            Err(e) => errors.push(format!("{}: {}", candidate.display(), e)),
        }
    }
    anyhow::bail!(
        "could not load any candidate — set TVM_LIB_DIR or TVM_HOME. \
         Tried:\n  {}",
        errors.join("\n  ")
    )
}

/// Run one graph on the given loaded model.
///
/// Routes through the native FFI path by default. If
/// `INFLECT_TVM_FORCE_SUBPROCESS=1` is set, falls back to
/// `scripts/tvm_infer.py` over stdin/stdout — the historical bridge,
/// kept as a diagnostic escape hatch.
pub fn invoke(
    model: &mut LoadedModel,
    graph: &str,
    inputs: Vec<GenericNamedTensor>,
) -> Result<Vec<GenericNamedTensor>, GenericInferenceError> {
    if !model.sessions.contains_key(graph) {
        return Err(GenericInferenceError::UnknownGraph(graph.to_string()));
    }

    if std::env::var_os("INFLECT_TVM_FORCE_SUBPROCESS").is_some() {
        return invoke_subprocess(model, graph, inputs);
    }

    invoke_native(model, graph, inputs)
}

/// Native FFI path. Auto-pads inputs to compiled shapes, runs the
/// Relax VM's `main`, copies outputs back into `TensorPayload`s, and
/// applies the encoder/decoder shape-reconciliation truncation.
fn invoke_native(
    model: &mut LoadedModel,
    graph: &str,
    inputs: Vec<GenericNamedTensor>,
) -> Result<Vec<GenericNamedTensor>, GenericInferenceError> {
    // Load graph-io.json to get positional input order and per-input
    // compile-time shapes. Missing sidecar is a hard error under the
    // native path — we need shape info to know how to pad.
    let all_io = load_graph_io(&model.source_dir).ok_or_else(|| {
        GenericInferenceError::ExecutionFailed(format!(
            "missing graph-io.json in {}; regenerate the bundle via \
             crates/inflect-tvm-kernel/scripts/tvm_compile.py",
            model.source_dir.display()
        ))
    })?;
    let graph_io = all_io.get(graph).ok_or_else(|| {
        GenericInferenceError::ExecutionFailed(format!(
            "graph '{graph}' not in graph-io.json; available: {:?}",
            all_io.keys().collect::<Vec<_>>()
        ))
    })?;

    let mut by_name: HashMap<String, GenericTensor> = inputs
        .into_iter()
        .map(|nt| (nt.name, nt.value))
        .collect();

    // Reorder + pad to compile shape.
    let mut padded_inputs: Vec<(String, GenericTensor)> = Vec::with_capacity(graph_io.inputs.len());
    for spec in &graph_io.inputs {
        let arr = by_name.remove(&spec.name).ok_or_else(|| {
            GenericInferenceError::InvalidInput(format!(
                "graph '{graph}' expects input '{}' but caller didn't supply it",
                spec.name
            ))
        })?;
        let padded = pad_to_expected(&spec.name, arr, &spec.shape)?;
        padded_inputs.push((spec.name.clone(), padded));
    }

    // Materialize DLManagedTensor storage for each padded input.
    // `_owners` keeps the raw buffers alive for the duration of the
    // FFI call; the ffi::Tensor objects created below keep pointers
    // into that memory. We DecRef those objects and drop `_owners`
    // together after the call returns.
    let session = model
        .sessions
        .get(graph)
        .expect("checked above via contains_key");
    let ffi = &model.ffi;

    // Convert each input to a TVMFFI Tensor object handle.
    // SAFETY: the DLManagedTensor is boxed onto the heap; ownership
    // passes to the Tensor via TVMFFITensorFromDLPack; the deleter we
    // set frees both the box and the Rust-side owned buffers.
    let mut tensor_handles: Vec<TVMFFIObjectHandle> = Vec::with_capacity(padded_inputs.len());
    for (name, padded) in &padded_inputs {
        let handle = unsafe { build_tensor_from_generic(ffi, padded) }.map_err(|e| {
            GenericInferenceError::InvalidInput(format!(
                "input '{name}': tensor construction failed: {e}"
            ))
        })?;
        tensor_handles.push(handle);
    }

    // Build the AnyView args and fire the call.
    // SAFETY: each Any references a live Tensor object; the array
    // outlives the call.
    let mut args: Vec<TVMFFIAny> = tensor_handles
        .iter()
        .copied()
        .map(any_from_tensor_obj)
        .collect();
    let result_any = unsafe { ffi.call(session.main_fn, &mut args) }.map_err(|msg| {
        GenericInferenceError::ExecutionFailed(format!("TVM VM main for '{graph}': {msg}"))
    });

    // Regardless of success, DecRef the input Tensor handles now —
    // they were rc'd on construction. Their DLManagedTensor deleters
    // run on the last decref, freeing the boxed buffers.
    for handle in &tensor_handles {
        // SAFETY: each handle was returned by TVMFFITensorFromDLPack
        // which increments the refcount; we discharge it.
        unsafe { (ffi.object_decref)(*handle) };
    }
    let result_any = result_any?;

    // Interpret the return. Single-output graph → Tensor; multi-output
    // (Relax tuple) → Array of Tensors.
    let mut output_tensors: Vec<GenericTensor> =
        Vec::with_capacity(graph_io.outputs.len());
    // SAFETY: extraction touches raw memory owned by the FFI object.
    // We DecRef the container immediately after copying data out.
    match result_any.type_index {
        n if n == KTVMFFI_TENSOR => {
            let obj = unsafe { result_any.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
            let tensor = unsafe { tensor_from_ffi_handle(obj) }.map_err(|e| {
                GenericInferenceError::ExecutionFailed(format!(
                    "graph '{graph}' single-output extract: {e}"
                ))
            })?;
            output_tensors.push(tensor);
            unsafe { (ffi.object_decref)(obj) };
        }
        n if n == KTVMFFI_ARRAY => {
            let arr_obj =
                unsafe { result_any.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
            let (size, items_ptr) = unsafe {
                let seq = object_cell_ptr::<TVMFFISeqCell>(arr_obj);
                ((*seq).size, (*seq).data as *const TVMFFIAny)
            };
            for i in 0..size {
                let item = unsafe { *items_ptr.offset(i as isize) };
                if item.type_index != KTVMFFI_TENSOR {
                    unsafe { (ffi.object_decref)(arr_obj) };
                    return Err(GenericInferenceError::ExecutionFailed(format!(
                        "graph '{graph}' output {i} type_index {} is not Tensor",
                        item.type_index
                    )));
                }
                let obj = unsafe { item.__bindgen_anon_2.v_obj } as TVMFFIObjectHandle;
                let tensor = unsafe { tensor_from_ffi_handle(obj) }.map_err(|e| {
                    GenericInferenceError::ExecutionFailed(format!(
                        "graph '{graph}' output {i} extract: {e}"
                    ))
                })?;
                output_tensors.push(tensor);
            }
            unsafe { (ffi.object_decref)(arr_obj) };
        }
        other => {
            return Err(GenericInferenceError::ExecutionFailed(format!(
                "graph '{graph}' returned unexpected type_index {other} (want Tensor or Array)"
            )));
        }
    }

    if output_tensors.len() != graph_io.outputs.len() {
        return Err(GenericInferenceError::ExecutionFailed(format!(
            "graph '{graph}' produced {} outputs; graph-io.json declares {}",
            output_tensors.len(),
            graph_io.outputs.len()
        )));
    }

    // Shape-generality reconciliation. Match tvm_infer.py verbatim.
    let mut by_name: HashMap<String, GenericTensor> = graph_io
        .outputs
        .iter()
        .cloned()
        .zip(output_tensors.into_iter())
        .collect();

    if graph == "encoder" {
        if let Some(y_mask) = by_name.get("y_mask") {
            let actual_frames = sum_last_axis_f32(y_mask);
            let frame_count = *y_mask.shape.last().unwrap_or(&0) as usize;
            let names: Vec<String> = by_name.keys().cloned().collect();
            for name in names {
                let val = by_name.get_mut(&name).unwrap();
                if val.shape.last().copied() == Some(frame_count as u32) {
                    truncate_last_axis(val, actual_frames);
                }
            }
        }
    }

    if graph == "decoder" {
        // Guest supplied y_mask; take actual_frames from the padded
        // input (before FFI call).
        let y_mask_in = padded_inputs
            .iter()
            .find(|(n, _)| n == "y_mask")
            .map(|(_, t)| t);
        if let (Some(y_mask), Some(wf)) = (y_mask_in, by_name.get("waveform")) {
            let actual_frames = sum_last_axis_f32(y_mask);
            let frame_count = *y_mask.shape.last().unwrap_or(&0) as usize;
            let sample_count = *wf.shape.last().unwrap_or(&0) as usize;
            if frame_count == 0 || sample_count % frame_count != 0 {
                return Err(GenericInferenceError::ExecutionFailed(format!(
                    "decoder waveform samples {sample_count} not a multiple of frame_count {frame_count}"
                )));
            }
            let hop = sample_count / frame_count;
            let actual_samples = actual_frames * hop;
            let wf = by_name.get_mut("waveform").unwrap();
            truncate_last_axis(wf, actual_samples);
        }
    }

    // Emit outputs in graph-io.json declaration order.
    let named: Vec<GenericNamedTensor> = graph_io
        .outputs
        .iter()
        .map(|name| GenericNamedTensor {
            name: name.clone(),
            value: by_name.remove(name).expect("checked count above"),
        })
        .collect();
    Ok(named)
}

/// Pad `arr` up to `expected` shape. Rank must match; each dim must
/// be <= expected. Mirrors `tvm_infer.py::_pad_to_expected`.
///
/// For `z_p` the last (frame) axis is filled by reflection instead of
/// zero — the Mitigation A implementation from
/// `docs/tvm-boundary-artifact.md` §4. Empirical measurement (2026-07)
/// finds the actual output is unchanged: the decoder's first
/// spatially-nontrivial op along the frame axis sits behind at least
/// one `Mul(*, y_mask)` step that still zeros the padded tail, so the
/// mirrored values never reach the ConvTranspose stack the artifact
/// originates in. The reflect-fill is retained anyway as (a) closer
/// to the doc's intent and (b) forward-compatible with any future
/// decoder rewrite that removes the pre-conv mask multiply. `y_mask`,
/// `tokens`, `lengths`, and `length_scale` all stay zero-padded —
/// mirror-padding y_mask specifically was measured to make the
/// artifact worse, and no other input has a padded ConvTranspose-fed
/// axis to reflect.
fn pad_to_expected(
    name: &str,
    arr: GenericTensor,
    expected: &[i64],
) -> Result<GenericTensor, GenericInferenceError> {
    // Empty expected (rank-0) means the caller shape is authoritative
    // — no padding needed. Same as graph-io.json's `"shape": []`
    // (scalars).
    if expected.is_empty() {
        return Ok(arr);
    }
    let expected_u: Vec<u32> = expected.iter().map(|&d| d as u32).collect();
    if arr.shape == expected_u {
        return Ok(arr);
    }
    if arr.shape.len() != expected_u.len() {
        return Err(GenericInferenceError::InvalidInput(format!(
            "input '{name}' rank {} != expected {} (actual {:?}, expected {:?})",
            arr.shape.len(),
            expected_u.len(),
            arr.shape,
            expected_u
        )));
    }
    for (d, (&actual, &target)) in arr.shape.iter().zip(expected_u.iter()).enumerate() {
        if actual > target {
            return Err(GenericInferenceError::InvalidInput(format!(
                "input '{name}' dim {d} = {actual} > compiled {target}"
            )));
        }
    }
    // Row-major pad. For each row-slice in the destination, copy the
    // source row into the leading part. For `z_p` the trailing part of
    // the last (frame) axis is filled by reflection of the source
    // (numpy `mode="reflect"`); for all other inputs the trailing part
    // stays zero.
    let dst_elems: usize = expected_u.iter().map(|&d| d as usize).product();
    let reflect_last = name == "z_p";
    macro_rules! pad_typed {
        ($src:expr, $ctor:ident) => {{
            let mut dst = vec![Default::default(); dst_elems];
            copy_padded(&$src, &arr.shape, &mut dst, &expected_u, reflect_last);
            GenericTensor {
                shape: expected_u,
                data: TensorPayload::$ctor(dst),
            }
        }};
    }
    let padded = match arr.data {
        TensorPayload::Float32(v) => pad_typed!(v, Float32),
        TensorPayload::Int64(v) => pad_typed!(v, Int64),
        TensorPayload::Int32(v) => pad_typed!(v, Int32),
        TensorPayload::Float16(v) => pad_typed!(v, Float16),
        TensorPayload::Int8(v) => pad_typed!(v, Int8),
        TensorPayload::Uint8(v) => pad_typed!(v, Uint8),
    };
    Ok(padded)
}

/// Row-major copy from source shape into dest shape. Dest is
/// pre-zeroed; only the leading rectangle is overwritten. When
/// `reflect_last` is set, the trailing part of the last axis is filled
/// by reflection of the source row (numpy `mode="reflect"`); all outer
/// axes remain zero-padded regardless.
fn copy_padded<T: Copy>(
    src: &[T],
    src_shape: &[u32],
    dst: &mut [T],
    dst_shape: &[u32],
    reflect_last: bool,
) {
    // The Inflect inputs are all rank-1 to rank-3. Generic n-D copy via
    // recursion on the leading axis; strides in elements.
    fn rec<T: Copy>(
        src: &[T],
        s_shape: &[u32],
        dst: &mut [T],
        d_shape: &[u32],
        reflect_last: bool,
    ) {
        if s_shape.is_empty() {
            debug_assert_eq!(src.len(), 1);
            debug_assert!(!dst.is_empty());
            dst[0] = src[0];
            return;
        }
        if s_shape.len() == 1 {
            let n = s_shape[0] as usize;
            let m = d_shape[0] as usize;
            dst[..n].copy_from_slice(&src[..n]);
            if reflect_last && m > n {
                reflect_pad_1d(&src[..n], &mut dst[..m]);
            }
            return;
        }
        let s_stride: usize = s_shape[1..].iter().map(|&d| d as usize).product();
        let d_stride: usize = d_shape[1..].iter().map(|&d| d as usize).product();
        let outer = s_shape[0] as usize;
        for i in 0..outer {
            rec(
                &src[i * s_stride..(i + 1) * s_stride],
                &s_shape[1..],
                &mut dst[i * d_stride..(i + 1) * d_stride],
                &d_shape[1..],
                reflect_last,
            );
        }
    }
    rec(src, src_shape, dst, dst_shape, reflect_last);
}

/// Extend `dst[..n]` (populated with the source row) to `dst[..m]` by
/// reflecting the row about its endpoints — numpy `mode="reflect"`.
/// For a source `[a, b, c, d]` extended to length 7 the result is
/// `[a, b, c, d, c, b, a]` (endpoints not repeated). Handles
/// arbitrary pad width via periodic reflection with period `2*(n-1)`.
/// Degenerate `n <= 1`: no reflection possible, leaves the tail as-is
/// (matches the pre-existing zero-fill).
fn reflect_pad_1d<T: Copy>(src: &[T], dst: &mut [T]) {
    let n = src.len();
    let m = dst.len();
    if n <= 1 || m <= n {
        return;
    }
    let period = 2 * (n - 1);
    for p in n..m {
        let mut q = p % period;
        if q >= n {
            q = period - q;
        }
        dst[p] = src[q];
    }
}

/// Sum the elements of a rank-N f32 tensor's last axis. For Inflect's
/// `y_mask` the tensor is `[1, 1, frames]` so this is just the sum of
/// the last dim; for a rank-1 tensor it's the sum of everything.
fn sum_last_axis_f32(tensor: &GenericTensor) -> usize {
    match &tensor.data {
        TensorPayload::Float32(v) => v.iter().map(|&x| x as f64).sum::<f64>() as usize,
        // y_mask is always f32 in the Inflect pipeline; the other
        // variants are here only for robustness.
        TensorPayload::Int64(v) => v.iter().copied().sum::<i64>() as usize,
        _ => 0,
    }
}

/// Slice the leading `n` elements of `tensor`'s last axis in place,
/// dropping the rest.
fn truncate_last_axis(tensor: &mut GenericTensor, keep: usize) {
    let last_dim = match tensor.shape.last().copied() {
        Some(d) if (d as usize) >= keep => d as usize,
        _ => return,
    };
    if last_dim == keep {
        return;
    }
    let outer: usize = tensor.shape[..tensor.shape.len() - 1]
        .iter()
        .map(|&d| d as usize)
        .product();
    macro_rules! trunc_typed {
        ($vec:expr) => {{
            let mut out = Vec::with_capacity(outer * keep);
            for row in $vec.chunks(last_dim) {
                out.extend_from_slice(&row[..keep]);
            }
            $vec.clear();
            $vec.extend(out);
        }};
    }
    match &mut tensor.data {
        TensorPayload::Float32(v) => trunc_typed!(v),
        TensorPayload::Int64(v) => trunc_typed!(v),
        TensorPayload::Int32(v) => trunc_typed!(v),
        TensorPayload::Float16(v) => trunc_typed!(v),
        TensorPayload::Int8(v) => trunc_typed!(v),
        TensorPayload::Uint8(v) => trunc_typed!(v),
    }
    let last = tensor.shape.len() - 1;
    tensor.shape[last] = keep as u32;
}

/// Rust-owned metadata backing a `DLManagedTensor`. Owns the shape,
/// strides, and the raw payload bytes. The `DLManagedTensor`'s
/// `manager_ctx` points at a `Box<InputStorage>`; the deleter reads it
/// back and drops it.
struct InputStorage {
    shape: Vec<i64>,
    strides: Vec<i64>,
    /// The tensor payload bytes. Kept as `Vec<u8>` so type-erasure is
    /// trivial; the DLTensor's dtype records the actual element type.
    #[allow(dead_code)]
    bytes: Vec<u8>,
}

/// Deleter registered on our DLManagedTensor — reclaims the box we
/// smuggled into `manager_ctx` plus the DLManagedTensor itself.
///
/// # Safety
///
/// Called by the TVM Tensor destructor when its refcount reaches 0.
/// `mt` must have been produced by [`build_tensor_from_generic`].
unsafe extern "C" fn free_managed_input(mt: *mut DLManagedTensor) {
    if mt.is_null() {
        return;
    }
    // SAFETY: manager_ctx was populated with `Box::into_raw(Box<InputStorage>)`.
    unsafe {
        if !(*mt).manager_ctx.is_null() {
            let ctx: Box<InputStorage> = Box::from_raw((*mt).manager_ctx as *mut InputStorage);
            drop(ctx);
        }
        let boxed_mt: Box<DLManagedTensor> = Box::from_raw(mt);
        drop(boxed_mt);
    }
}

/// Construct a TVMFFI Tensor object from a [`GenericTensor`]. Ownership
/// of the data bytes transfers into a heap-allocated [`InputStorage`],
/// which is dropped by [`free_managed_input`] when the Tensor's
/// refcount reaches 0.
///
/// # Safety
///
/// The returned handle owns one strong reference — caller must DecRef.
pub(crate) unsafe fn build_tensor_from_generic(
    ffi: &Api,
    tensor: &GenericTensor,
) -> Result<TVMFFIObjectHandle, String> {
    let (dtype, bytes) = match &tensor.data {
        TensorPayload::Float32(v) => (
            DLDataType {
                code: KDL_FLOAT,
                bits: 32,
                lanes: 1,
            },
            slice_as_bytes(v),
        ),
        TensorPayload::Int64(v) => (
            DLDataType {
                code: KDL_INT,
                bits: 64,
                lanes: 1,
            },
            slice_as_bytes(v),
        ),
        TensorPayload::Float16(_)
        | TensorPayload::Int32(_)
        | TensorPayload::Uint8(_)
        | TensorPayload::Int8(_) => {
            return Err(
                "element type not implemented in the M9 native TVMFFI path".to_string(),
            );
        }
    };

    // Rank-0 (scalar) tensors have empty shape. DLPack requires
    // shape=NULL when ndim=0, and same for strides. Keep the vectors
    // empty in that case and pass null pointers.
    let shape_i64: Vec<i64> = tensor.shape.iter().map(|&d| d as i64).collect();
    let strides_i64: Vec<i64> = compute_row_major_strides(&shape_i64);
    let ndim = shape_i64.len() as i32;

    let mut storage = Box::new(InputStorage {
        shape: shape_i64,
        strides: strides_i64,
        bytes,
    });
    let data_ptr = storage.bytes.as_mut_ptr() as *mut std::os::raw::c_void;
    let (shape_ptr, strides_ptr) = if ndim == 0 {
        (std::ptr::null_mut::<i64>(), std::ptr::null_mut::<i64>())
    } else {
        (
            storage.shape.as_mut_ptr(),
            storage.strides.as_mut_ptr(),
        )
    };
    let dl_tensor = DLTensor {
        data: data_ptr,
        device: DLDevice {
            device_type: KDL_CPU as u32,
            device_id: 0,
        },
        ndim,
        dtype,
        shape: shape_ptr,
        strides: strides_ptr,
        byte_offset: 0,
    };
    let mt_box = Box::new(DLManagedTensor {
        dl_tensor,
        manager_ctx: Box::into_raw(storage) as *mut std::os::raw::c_void,
        deleter: Some(free_managed_input),
    });
    let mt_raw = Box::into_raw(mt_box);

    let mut out: TVMFFIObjectHandle = std::ptr::null_mut();
    // SAFETY: mt_raw points at a heap-allocated DLManagedTensor whose
    // deleter properly reclaims itself + its InputStorage. On success
    // ownership passes to the Tensor.
    let rc = unsafe { (ffi.tensor_from_dlpack)(mt_raw, 0, 1, &mut out) };
    if rc != 0 {
        // On failure, spec requires the caller to call deleter itself.
        unsafe { free_managed_input(mt_raw) };
        let err = unsafe { ffi.take_raised_error() }
            .unwrap_or_else(|| format!("TVMFFITensorFromDLPack rc={rc}"));
        return Err(err);
    }
    Ok(out)
}

/// Copy an FFI Tensor's data out into a [`GenericTensor`]. Reads the
/// DLTensor immediately after the object header (per c_api.h layout).
///
/// # Safety
///
/// `obj` must be a live Tensor object handle (`type_index ==
/// kTVMFFITensor`). Caller retains ownership; DecRef separately.
pub(crate) unsafe fn tensor_from_ffi_handle(obj: TVMFFIObjectHandle) -> Result<GenericTensor, String> {
    let dl = unsafe { object_cell_ptr::<DLTensor>(obj) };
    // SAFETY: dl points at the DLTensor immediately following the
    // TVMFFIObject header — same offset the c_api.h inline helper uses.
    let (ndim, dtype, shape_ptr, strides_ptr, data_ptr, byte_offset) = unsafe {
        (
            (*dl).ndim,
            (*dl).dtype,
            (*dl).shape,
            (*dl).strides,
            (*dl).data,
            (*dl).byte_offset,
        )
    };
    if ndim < 0 {
        return Err(format!("negative ndim: {ndim}"));
    }
    let shape_i64: Vec<i64> = if ndim == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(shape_ptr, ndim as usize) }.to_vec()
    };
    let numel: i64 = if shape_i64.is_empty() {
        1
    } else {
        shape_i64.iter().product()
    };
    if numel < 0 {
        return Err(format!("shape multiplies to negative: {shape_i64:?}"));
    }
    let numel = numel as usize;

    // Row-major contiguous read — if strides differ we still copy
    // sequentially (Relax outputs are row-major, but a defensive check
    // guards against a future backend layout change).
    if !strides_ptr.is_null() && ndim > 0 {
        let strides =
            unsafe { std::slice::from_raw_parts(strides_ptr, ndim as usize) };
        let expected = compute_row_major_strides(&shape_i64);
        if strides != expected.as_slice() {
            return Err(format!(
                "output strides {strides:?} != row-major {expected:?}; \
                 non-contiguous tensor extraction not implemented"
            ));
        }
    }

    let shape_u32: Vec<u32> = shape_i64.iter().map(|&d| d as u32).collect();
    let base = unsafe { (data_ptr as *const u8).add(byte_offset as usize) };
    let payload = if dtype.code == KDL_FLOAT && dtype.bits == 32 && dtype.lanes == 1 {
        let slice = unsafe { std::slice::from_raw_parts(base as *const f32, numel) };
        TensorPayload::Float32(slice.to_vec())
    } else if dtype.code == KDL_INT && dtype.bits == 64 && dtype.lanes == 1 {
        let slice = unsafe { std::slice::from_raw_parts(base as *const i64, numel) };
        TensorPayload::Int64(slice.to_vec())
    } else {
        return Err(format!(
            "unsupported output dtype code={} bits={} lanes={}",
            dtype.code, dtype.bits, dtype.lanes
        ));
    };
    Ok(GenericTensor {
        shape: shape_u32,
        data: payload,
    })
}

/// Row-major stride vector, in element units. For shape `[a, b, c]` this
/// returns `[b*c, c, 1]`.
fn compute_row_major_strides(shape: &[i64]) -> Vec<i64> {
    let mut out = vec![1i64; shape.len()];
    for i in (0..shape.len().saturating_sub(1)).rev() {
        out[i] = out[i + 1] * shape[i + 1];
    }
    out
}

/// Re-interpret a typed slice as bytes and copy to a Vec<u8>. Used
/// when we need an owned byte payload backing the DLTensor.
fn slice_as_bytes<T: Copy>(v: &[T]) -> Vec<u8> {
    let byte_len = std::mem::size_of_val(v);
    let ptr = v.as_ptr() as *const u8;
    // Safety: T is Copy and we're taking a byte view of a valid &[T].
    unsafe { std::slice::from_raw_parts(ptr, byte_len) }.to_vec()
}

// --- Subprocess fallback ---------------------------------------------
//
// The historical M9 subprocess bridge. Kept behind
// `INFLECT_TVM_FORCE_SUBPROCESS=1` as a diagnostic escape hatch during
// FFI-path bake-in. Same wire format as `scripts/tvm_infer.py`.

fn invoke_subprocess(
    model: &mut LoadedModel,
    graph: &str,
    inputs: Vec<GenericNamedTensor>,
) -> Result<Vec<GenericNamedTensor>, GenericInferenceError> {
    let request = SubprocessRequest {
        model_dir: model.source_dir.clone(),
        graph: graph.to_string(),
        inputs: inputs.into_iter().map(SubprocessTensor::from_generic).collect(),
    };
    let response = call_python_bridge(&request).map_err(|e| {
        GenericInferenceError::ExecutionFailed(format!(
            "tvm_infer subprocess for graph '{graph}': {e:#}"
        ))
    })?;

    if let Some(msg) = response.error {
        return Err(GenericInferenceError::ExecutionFailed(format!(
            "tvm_infer for '{graph}': {msg}"
        )));
    }
    let outputs = response.outputs.ok_or_else(|| {
        GenericInferenceError::ExecutionFailed(format!(
            "tvm_infer for '{graph}': response missing 'outputs' and 'error'"
        ))
    })?;

    outputs
        .into_iter()
        .map(SubprocessTensor::into_generic)
        .collect::<Result<Vec<_>, _>>()
        .map_err(GenericInferenceError::InvalidInput)
}

#[derive(Serialize)]
struct SubprocessRequest {
    model_dir: PathBuf,
    graph: String,
    inputs: Vec<SubprocessTensor>,
}

#[derive(Serialize, Deserialize)]
struct SubprocessTensor {
    name: String,
    shape: Vec<u32>,
    dtype: String,
    data_b64: String,
}

#[derive(Deserialize)]
struct SubprocessResponse {
    outputs: Option<Vec<SubprocessTensor>>,
    error: Option<String>,
}

impl SubprocessTensor {
    fn from_generic(nt: GenericNamedTensor) -> Self {
        let (dtype, bytes) = match nt.value.data {
            TensorPayload::Float32(v) => ("float32", cast_bytes(&v)),
            TensorPayload::Float16(v) => ("float16", cast_bytes(&v)),
            TensorPayload::Int32(v) => ("int32", cast_bytes(&v)),
            TensorPayload::Int64(v) => ("int64", cast_bytes(&v)),
            TensorPayload::Uint8(v) => ("uint8", v),
            TensorPayload::Int8(v) => ("int8", cast_bytes(&v)),
        };
        Self {
            name: nt.name,
            shape: nt.value.shape,
            dtype: dtype.to_string(),
            data_b64: B64.encode(&bytes),
        }
    }

    fn into_generic(self) -> Result<GenericNamedTensor, String> {
        let raw = B64
            .decode(&self.data_b64)
            .map_err(|e| format!("base64 decode for '{}': {e}", self.name))?;
        let payload = match self.dtype.as_str() {
            "float32" => TensorPayload::Float32(uncast_bytes(&raw)),
            "float16" => TensorPayload::Float16(uncast_bytes(&raw)),
            "int32" => TensorPayload::Int32(uncast_bytes(&raw)),
            "int64" => TensorPayload::Int64(uncast_bytes(&raw)),
            "uint8" => TensorPayload::Uint8(raw),
            "int8" => TensorPayload::Int8(uncast_bytes(&raw)),
            other => return Err(format!("unsupported output dtype '{other}'")),
        };
        Ok(GenericNamedTensor {
            name: self.name,
            value: GenericTensor {
                shape: self.shape,
                data: payload,
            },
        })
    }
}

fn cast_bytes<T: Copy>(v: &[T]) -> Vec<u8> {
    let byte_len = std::mem::size_of_val(v);
    let ptr = v.as_ptr() as *const u8;
    // Safety: T is Copy and we're taking a byte view of a valid &[T].
    unsafe { std::slice::from_raw_parts(ptr, byte_len) }.to_vec()
}

fn uncast_bytes<T: Copy + Default>(bytes: &[u8]) -> Vec<T> {
    let elem = std::mem::size_of::<T>();
    debug_assert!(bytes.len() % elem == 0, "byte length not aligned to T");
    let n = bytes.len() / elem;
    let mut out: Vec<T> = vec![T::default(); n];
    let dst = out.as_mut_ptr() as *mut u8;
    // Safety: dst has exactly n*elem bytes, matching bytes.len(); T is Copy.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
    out
}

fn call_python_bridge(req: &SubprocessRequest) -> Result<SubprocessResponse> {
    let script = script_path().context("locating tvm_infer.py")?;
    let python = std::env::var("INFLECT_TVM_PYTHON").unwrap_or_else(|_| "python3".into());

    let mut child = Command::new(&python)
        .arg(&script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("spawn `{} {}`", python, script.display()))?;

    let request_json = serde_json::to_vec(req).context("serialize subprocess request")?;
    child
        .stdin
        .as_mut()
        .expect("stdin was piped")
        .write_all(&request_json)
        .context("write request to subprocess stdin")?;
    drop(child.stdin.take());

    let output = child.wait_with_output().context("wait for subprocess")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if let Ok(resp) = serde_json::from_slice::<SubprocessResponse>(&output.stdout) {
            return Ok(resp);
        }
        anyhow::bail!(
            "subprocess exited {:?}; stderr:\n{}",
            output.status.code(),
            stderr
        );
    }
    serde_json::from_slice::<SubprocessResponse>(&output.stdout).with_context(|| {
        format!(
            "parse subprocess response as JSON; stdout head: {}",
            String::from_utf8_lossy(&output.stdout[..output.stdout.len().min(200)])
        )
    })
}

fn script_path() -> Result<PathBuf> {
    if let Ok(p) = std::env::var("INFLECT_TVM_INFER_SCRIPT") {
        return Ok(PathBuf::from(p));
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let script = manifest.join("scripts/tvm_infer.py");
    if !script.exists() {
        anyhow::bail!(
            "tvm_infer.py not found at {} — set INFLECT_TVM_INFER_SCRIPT",
            script.display()
        );
    }
    Ok(script)
}

// --- graph-io.json --------------------------------------------------

#[derive(Deserialize, Clone)]
struct GraphIo {
    inputs: Vec<InputSpec>,
    #[serde(default)]
    outputs: Vec<String>,
}

#[derive(Deserialize, Clone)]
struct InputSpec {
    name: String,
    #[serde(default)]
    shape: Vec<i64>,
}

fn load_graph_io(model_dir: &Path) -> Option<HashMap<String, GraphIo>> {
    let path = model_dir.join("graph-io.json");
    let bytes = std::fs::read(&path).ok()?;
    serde_json::from_slice(&bytes).ok()
}
