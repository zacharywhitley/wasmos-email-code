//! `tvm-runtime-component` — wasm component exporting
//! `host:tvm-runtime/runtime@0.1.0` backed by the ported
//! `tegmentum/tvm-rt-wasm` C runtime (branch `port/tvm-0.25`) vendored
//! under `vendor/tvm-rt-wasm/`.
//!
//! Composed with `inference-provider-tvm.wasm` via `wac plug`, this
//! component satisfies the layer-1 TVM primitive without host-side
//! linkage — the ADR-0004 browser-lane story documented in
//! `docs/milestone-13-plan.md` §3.6.
//!
//! ## Shape lineage
//!
//! Physical layout: mirrors `crates/phonemizer-provider-piper/` —
//! vendored C source under `vendor/` linked via `build.rs` (which
//! drives the fork's CMakeLists against wasi-sdk producing
//! `libtvm-rt-core.a` + `libtvm-rt-backend-relax-vm.a`).
//!
//! Code idiom: mirrors `crates/inference-provider-tvm/` — wasm-gated
//! `Guest` / `GuestSession` impls, WIT-first error mapping. That crate
//! is the *importing* side of the same interface this crate *exports*.
//!
//! ## Design decision: module bytes vs. system library
//!
//! The WIT interface takes `session::load(module-bytes: list<u8>)`. The
//! ported runtime, when built under `USE_WASI_SDK`, has no dlopen —
//! `TVM_RT_HAS_SHARED_LIB` is `0` (see
//! `vendor/tvm-rt-wasm/src/core/module/shared_library.c`). Kernels and
//! Relax VM bytecode enter the wasm world at *link time*, registered
//! via the `TVMBackendRegisterSystemLibSymbol` "system library"
//! pattern (see `test/encoder_test.c` for the reference driver).
//!
//! Consequence for `session::load`: the ported runtime supports one VM
//! at a time, bound to whatever kernels the wasm binary was linked
//! against. This component currently ships with **no kernels linked
//! in**, so `session::load` reports `Unsupported` with a message
//! naming the composition step that will supply them (13.6).
//!
//! Once 13.6 lands the composition machinery, `session::load` will
//! resolve to `TVM_RT_WASM_RelaxVirtualMachineCreate(NULL, cpu, 1)` —
//! `NULL` module handle telling the VM to use the system library —
//! and cache the resulting handle in the `SessionRes` resource. The
//! bytes remain unused at that layer; the composed inference provider
//! is the source of truth for the model. This is the honest reflection
//! of the runtime's design, not a workaround.
//!
//! `session::run` is fully implemented against the C runtime — once a
//! session exists, marshalling positional inputs to `DLTensor`, calling
//! `SetInput`/`Run`/`GetOutput`, and mapping outputs back is
//! straightforward.

// -- WasmOS provider-manifest custom section --------------------------
// ADR-0001 (Decided #3): WasmOS's resolver reads a
// `wasmos-provider-manifest` blob from whichever carrier a component
// ships it in. For a `.wasm` component that carrier is a Wasm custom
// section of the same name. Gated on `target_family = "wasm"` because
// `link_section` on macOS / ELF hosts wants a segment,section pair;
// the custom-section semantics only apply on the wasm target. Same
// shape as `inference-provider-tvm/src/lib.rs`.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// Wasm-target guest impl. Gated so `cargo build` on a native host
// (which doesn't run cargo-component and therefore has no generated
// `src/bindings.rs`) compiles the crate as an empty rlib.
#[cfg(target_family = "wasm")]
mod component {
    // M14.8 variant selection.  The CPU-only default emits the base
    // `tvm-runtime-component` world (host:tvm-runtime EXPORT only);
    // `--features webgpu` picks the sibling world that adds a
    // `browser:webgpu/gpu@0.9.0` IMPORT for the whole-archive-linked
    // WebGPU accelerator library.
    #[cfg(not(feature = "webgpu"))]
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "tvm-runtime-component",
            path: "wit",
            generate_all,
        });
    }
    #[cfg(feature = "webgpu")]
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "tvm-runtime-component-webgpu",
            path: "wit",
            generate_all,
        });
    }

    use std::cell::RefCell;
    use std::ffi::{c_char, c_int, c_uint, c_void, CStr};

    use bindings::exports::host::tvm_runtime::runtime::{
        Guest, GuestSession, RuntimeError, Session, Tensor, TensorData,
    };

    // ── DLPack C types (subset the runtime consumes) ──────────────────
    // Field order mirrors `vendor/tvm-rt-wasm/3rdparty/dlpack/include/
    // dlpack/dlpack.h`. Kept as plain `#[repr(C)]` structs rather than
    // dragging in a bindgen — the surface is small and stable enough
    // that hand-transcription is cheaper than adding a build-time
    // codegen step.

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct DLDevice {
        device_type: i32, // DLDeviceType enum
        device_id: i32,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    struct DLDataType {
        code: u8,  // DLDataTypeCode enum (kDLInt=0, kDLUInt=1, kDLFloat=2)
        bits: u8,  // 8, 16, 32, 64
        lanes: u16, // scalar = 1
    }

    #[repr(C)]
    struct DLTensor {
        data: *mut c_void,
        device: DLDevice,
        ndim: i32,
        dtype: DLDataType,
        shape: *mut i64,
        strides: *mut i64,
        byte_offset: u64,
    }

    const K_DL_CPU: i32 = 1;
    const K_DL_INT: u8 = 0;
    const K_DL_UINT: u8 = 1;
    const K_DL_FLOAT: u8 = 2;
    // DLPack device-type enum for WebGPU. Matches
    // `vendor/tvm-rt-wasm/3rdparty/dlpack/include/dlpack/dlpack.h`
    // `kDLWebGPU = 15`. Only referenced by the hybrid variant's
    // decoder session — CPU-only builds never hit this branch.
    #[cfg(webgpu_hybrid)]
    const K_DL_WEBGPU: i32 = 15;

    // ── Ported runtime C API (from include/relax_vm.h) ────────────────
    // The runtime is entirely C; the `TVM_DLL` visibility attribute is
    // benign for our linking since we consume the static archives.
    //
    // Opaque VM handle. The C header defines
    // `typedef struct TVM_RT_WASM_RelaxVirtualMachine_st *
    //     TVM_RT_WASM_RelaxVirtualMachine;` — the outer pointer is the
    // handle.
    type TVMRelaxVM = *mut c_void;
    type TVMModuleHandle = *mut c_void;

    // Link directives live in build.rs (rustc-link-lib) so we can
    // apply `+whole-archive` modifiers there without tripping rustc's
    // "overriding linking modifiers" gate that #[link(..)] triggers.
    extern "C" {
        fn TVM_RT_WASM_RelaxVirtualMachineCreate(
            module_handle: TVMModuleHandle,
            devices: *const DLDevice,
            num_dev: c_uint,
        ) -> TVMRelaxVM;

        fn TVM_RT_WASM_RelaxVirtualMachineFree(vm: TVMRelaxVM) -> c_int;

        fn TVM_RT_WASM_RelaxVirtualMachineRun(
            vm: TVMRelaxVM,
            func_name: *const c_char,
        ) -> c_int;

        fn TVM_RT_WASM_RelaxVirtualMachineSetInput(
            vm: TVMRelaxVM,
            func_name: *const c_char,
            index: c_uint,
            data_in: *const DLTensor,
        ) -> c_int;

        fn TVM_RT_WASM_RelaxVirtualMachineGetOutput(
            vm: TVMRelaxVM,
            func_name: *const c_char,
            index: c_uint,
            data_out: *mut DLTensor,
        ) -> c_int;

        fn TVM_RT_WASM_RelaxVirtualMachineGetNumOutputs(
            vm: TVMRelaxVM,
            func_name: *const c_char,
        ) -> c_int;

        /// Landed by the port at commit `752d3e2` — two-pass query for
        /// an output tensor's ndim, dtype, and shape without copying
        /// data. See `vendor/tvm-rt-wasm/include/relax_vm.h`. The wrapper
        /// uses this to size a `DLTensor` before calling GetOutput.
        fn TVM_RT_WASM_RelaxVirtualMachineGetOutputShape(
            vm: TVMRelaxVM,
            func_name: *const c_char,
            index: c_uint,
            out_ndim: *mut i32,
            out_dtype: *mut DLDataType,
            out_shape: *mut i64,
            shape_capacity: i32,
        ) -> c_int;

        /// Landed by the port (M13.7) — same shape as
        /// `RelaxVirtualMachineCreate` but binds the VM to a specific
        /// `system_lib_prefix` sub-namespace so the dual-model wasm
        /// variant (encoder+decoder linked into the same binary with
        /// distinct TVM prefixes) can route each `session::load` call
        /// to the correct library_bin.
        fn TVM_RT_WASM_RelaxVirtualMachineCreateWithPrefix(
            prefix: *const c_char,
            devices: *const DLDevice,
            num_dev: c_uint,
        ) -> TVMRelaxVM;

        // Not in relax_vm.h but universally exported by the runtime's
        // c_runtime_api.c — provides last-error text on any non-zero
        // status. Matches `test/encoder_test.c`'s `TVMGetLastError()`
        // usage.
        fn TVMGetLastError() -> *const c_char;
    }

    // ── Model-variant registration (13.7 Phase 1) ────────────────────
    // When the crate is built with a whole-archive-linked model kernels
    // library (see build.rs — `TVM_MODEL_KERNELS_LIB` env var), the
    // C-side ships:
    //
    //   * `enc___tvm_ffi__library_bin` (and `dec_...`) — the Relax-VM
    //     bytecode blob for each model. Registered by devc.o's C++
    //     constructor via `TVMFFIEnvModRegisterSystemLibSymbol`, which
    //     the fork bridges into the sys-lib trie.
    //
    //   * `enc___tvm_ffi__library_ctx` (and `dec_...`) — a weak `void *`
    //     slot the port's SystemLibraryModuleCreateWithPrefix writes the
    //     base module handle into so TIR kernels that consult it get a
    //     valid pointer. Exposed by lib0.o.
    //
    //   * `tvm_variant_register_kernels()` — thin bridge emitted by
    //     `scripts/build-vits-variant.sh` that calls both encoder- and
    //     decoder-specific stub functions in sequence; each registers
    //     the corresponding library_ctx slot + every TIR kernel under
    //     its prefixed name (`enc_add`, `dec_add`, ...).
    //
    // The registration function has to run exactly once before any VM
    // create — the port's TVMBackendRegisterSystemLibSymbol refuses new
    // registrations after the first SystemLibraryModuleCreate call.
    // `ensure_kernels_init` is the OnceLock gate.
    #[cfg(model_kernels_linked)]
    extern "C" {
        fn tvm_variant_register_kernels() -> c_int;
    }

    /// One-time registration of every model kernel + library_ctx slot
    /// shipped by the variant's whole-archive-linked bundle. Idempotent;
    /// result is cached in a OnceLock so subsequent `session::load`
    /// calls skip the C work.
    #[cfg(model_kernels_linked)]
    fn ensure_kernels_init() -> Result<(), String> {
        use std::sync::OnceLock;
        static INIT: OnceLock<Result<(), String>> = OnceLock::new();
        INIT.get_or_init(|| {
            // SAFETY: registers static addresses provided by devc.o /
            // lib0.o. The port's `TVMBackendRegisterSystemLibSymbol`
            // guards internal state; on failure it returns nonzero and
            // sets an error we surface here.
            let st = unsafe { tvm_variant_register_kernels() };
            if st != 0 {
                return Err(format!(
                    "tvm_variant_register_kernels() failed: status={st} err={}",
                    last_error()
                ));
            }
            Ok(())
        })
        .clone()
    }

    /// Base-component build (no model kernels linked). Reports the
    /// missing-variant condition so `session::load` fails with an
    /// actionable message pointing at the variant build script.
    #[cfg(not(model_kernels_linked))]
    fn ensure_kernels_init() -> Result<(), String> {
        Err(
            "this is the base tvm-runtime-component; it ships no kernels. \
             Build the dual-model variant via \
             crates/tvm-runtime-component/scripts/build-vits-variant.sh \
             (see milestone-13-plan.md §4 13.7 Phase 1)"
                .to_string(),
        )
    }

    /// Per-load system-lib prefix selection.
    ///
    /// Two variants (see `build.rs` TVM_MODEL_VARIANT dispatch):
    ///
    /// * **Default (`vits`, no `mobilenet_variant` cfg)** — dual-model
    ///   VITS bundle: `inference-provider-tvm` calls `session::load`
    ///   twice (encoder, then decoder) and the wasm variant packages
    ///   both models' kernels under `enc_` / `dec_` prefixes. Third+
    ///   call rejects with an error to make an unexpected reload path
    ///   loud.
    ///
    /// * **`mobilenet_variant` cfg** — single-graph MobileNet bundle
    ///   with a single `mob_` prefix. Only one `session::load` call is
    ///   expected; second+ call rejects. Enables the aggregator's
    ///   `tvm-wasi-nn-mobilenet` row (apples-to-apples with `ort-wasi-nn`
    ///   through the wasi:nn seam).
    ///
    /// The prefix routing is always by load ORDER, not by graph name —
    /// the wasm runtime is entirely system-lib driven and the `bytes`
    /// argument to `session::load` is ignored (see module doc "module
    /// bytes vs. system library"). Cognition's providers (VITS: via
    /// `crates/inference-provider-tvm`; MobileNet: via
    /// `crates/wasi-nn-tvm-mobilenet-smoke` through the wasi:nn
    /// satisfier) issue the loads in the expected order.
    #[cfg(not(mobilenet_variant))]
    fn next_prefix_for_load() -> Result<&'static str, String> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::SeqCst);
        match n {
            0 => Ok("enc_"),
            1 => Ok("dec_"),
            _ => Err(format!(
                "session::load called {} times, but this dual-model \
                 VITS variant only ships encoder (`enc_`) + decoder (`dec_`). \
                 The wasm-lane bytes-to-prefix routing is by load order; \
                 more than 2 loads means the provider changed shape",
                n + 1
            )),
        }
    }

    #[cfg(mobilenet_variant)]
    fn next_prefix_for_load() -> Result<&'static str, String> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::SeqCst);
        match n {
            0 => Ok("mob_"),
            _ => Err(format!(
                "session::load called {} times, but this single-graph \
                 MobileNet variant only ships one model (`mob_`). \
                 The wasm-lane bytes-to-prefix routing is by load order; \
                 more than 1 load means the provider changed shape",
                n + 1
            )),
        }
    }

    /// Read the runtime's last-error string as a Rust `String`. Called
    /// after any C API returns non-zero. Safe to call even if the
    /// runtime never set an error (returns `"(no error)"`).
    fn last_error() -> String {
        // SAFETY: TVMGetLastError returns a pointer to thread-local
        // static storage owned by the C runtime; the string is
        // NUL-terminated. Never NULL in practice (fork's
        // implementation returns "" when no error) but we defend
        // anyway.
        unsafe {
            let ptr = TVMGetLastError();
            if ptr.is_null() {
                return "(no error)".to_string();
            }
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    }

    // ── WIT resource wiring ───────────────────────────────────────────

    struct Component;

    /// The session resource backing the WIT `session` type. Owns:
    ///
    ///   - The `TVM_RT_WASM_RelaxVirtualMachine` handle. Freed by the
    ///     `Drop` impl via `TVM_RT_WASM_RelaxVirtualMachineFree`.
    ///
    ///   - The per-session heap-allocated shape/stride buffers we hand
    ///     to the C runtime through `SetInput` — kept alive for the
    ///     duration of each `run` call. Not persisted across calls;
    ///     each `run` rebuilds them and drops them on return.
    ///
    /// `RefCell` because `GuestSession::run` takes `&self` but the
    /// runtime is inherently stateful (`SetInput` mutates VM state).
    pub struct SessionRes {
        vm: RefCell<TVMRelaxVM>,
    }

    impl Drop for SessionRes {
        fn drop(&mut self) {
            let vm = *self.vm.borrow();
            if !vm.is_null() {
                // SAFETY: `vm` was created by
                // `TVM_RT_WASM_RelaxVirtualMachineCreate` and hasn't
                // been freed elsewhere (SessionRes owns it uniquely).
                unsafe {
                    TVM_RT_WASM_RelaxVirtualMachineFree(vm);
                }
            }
        }
    }

    impl Guest for Component {
        type Session = SessionRes;
    }

    impl GuestSession for SessionRes {
        /// Load a Relax-VM compiled graph.
        ///
        /// Dispatches through `TVM_RT_WASM_RelaxVirtualMachineCreate`
        /// with `NULL` module handle so the runtime uses its system-
        /// library slot (populated by `TVMBackendRegisterSystemLibSymbol`
        /// during startup). Under `USE_WASI_SDK`, `dlopen` is
        /// unavailable (see the module-level "module bytes vs. system
        /// library" note), so the bytes argument is intentionally
        /// unused at this layer — the wasm binary decides at link time
        /// which model's kernels are present. Cognition's 13.6
        /// composition wires the compiled Relax kernels via `wac plug`
        /// on top of this component; on that composed artifact,
        /// `Create` succeeds. On this bare component, `Create` will
        /// fail with a system-library-not-registered error surfaced as
        /// `InvalidModel(last_error())`.
        ///
        /// **Caller contract**: since the payload is discarded, callers
        /// should pass an empty slice — reading and marshalling a
        /// ~40 MB tar just for `let _ = module_bytes` was the dominant
        /// wall-clock contributor to the Node+JSPI VITS run before the
        /// wasi-nn-tvm satisfier was fixed to pass `&[]`. The WIT
        /// signature is kept as `list<u8>` for symmetry with
        /// `host:onnx-runtime.session::load` (whose bytes are load-
        /// bearing) and to leave room for a future variant that
        /// re-enables dlopen or a debug build that verifies the tar
        /// magic before proceeding.
        fn load(module_bytes: Vec<u8>) -> Result<Session, RuntimeError> {
            let _ = module_bytes;
            // Register both models' kernels + library_ctx slots on the
            // first call. On the base component this fails with an
            // actionable "no kernels linked" error.
            if let Err(msg) = ensure_kernels_init() {
                return Err(RuntimeError::InvalidModel(msg));
            }
            // Pick prefix by load order — see next_prefix_for_load doc.
            let prefix = next_prefix_for_load()
                .map_err(RuntimeError::InvalidModel)?;
            let prefix_c = std::ffi::CString::new(prefix).unwrap();
            let cpu = DLDevice {
                device_type: K_DL_CPU,
                device_id: 0,
            };
            // M14 sub-task 14.8 — hybrid device selection. In the
            // webgpu-hybrid variant (`TVM_ENABLE_WEBGPU=1` at build
            // time), the encoder (`enc_`) stays on CPU — its Relax
            // tar was compiled with `target=llvm/wasm32-wasi`, and
            // M14.6b established the WGSL v1 subset can't lower the
            // encoder's length-mask fusion path — while the decoder
            // (`dec_`) runs on WebGPU (its Relax tar was compiled
            // with `target=webgpu`, kernels dispatch through
            // `tvm-rt-accelerator-webgpu` per 14.7). Device list
            // ordering matches `test/decoder_webgpu_test.c` in the
            // fork: WebGPU at index 0 (primary compute device the
            // alloc-storage instructions target), CPU at index 1
            // for host-side helpers.
            //
            // M14 follow-on — full-WebGPU device selection. The
            // `webgpu_full` cfg (set by `TVM_ENABLE_WEBGPU_FULL=1`,
            // which implies `TVM_ENABLE_WEBGPU=1`) routes BOTH
            // prefixes to `[webgpu, cpu]`. This variant links a
            // WebGPU-target encoder tar (built by the fork's
            // `test/compile_encoder_webgpu.py` after M14.6f patched
            // the ONNX for WGSL v1 codegen) and depends on the
            // runtime shadow-buffer fix from fork commit `1623a29`
            // for the encoder's aliased-in-place cumsum path.
            //
            // On the CPU-only base build, both prefixes get a CPU-
            // only device list — behaviour byte-identical to M13.
            // Build the device list. On CPU-only builds and on the
            // encoder branch of the hybrid build, it's `[cpu]`. On
            // the decoder branch of the hybrid build (or either
            // branch of the full build), it's `[webgpu, cpu]`.
            // `dev_list` outlives the C call in this scope (bind
            // before the unsafe block).
            #[cfg(webgpu_full)]
            let dev_list: Vec<DLDevice> = {
                let _ = prefix; // both prefixes get the same device list
                vec![
                    DLDevice { device_type: K_DL_WEBGPU, device_id: 0 },
                    cpu,
                ]
            };
            #[cfg(all(webgpu_hybrid, not(webgpu_full)))]
            let dev_list: Vec<DLDevice> = if prefix == "dec_" {
                vec![
                    DLDevice { device_type: K_DL_WEBGPU, device_id: 0 },
                    cpu,
                ]
            } else {
                vec![cpu]
            };
            #[cfg(not(webgpu_hybrid))]
            let dev_list: Vec<DLDevice> = vec![cpu];
            // SAFETY: `dev_list` outlives the call; the runtime
            // copies the device list before returning. `prefix_c`
            // lives through the call.
            let vm = unsafe {
                TVM_RT_WASM_RelaxVirtualMachineCreateWithPrefix(
                    prefix_c.as_ptr(),
                    dev_list.as_ptr(),
                    dev_list.len() as c_uint,
                )
            };
            if vm.is_null() {
                return Err(RuntimeError::InvalidModel(format!(
                    "TVM_RT_WASM_RelaxVirtualMachineCreateWithPrefix('{}') \
                     returned NULL: {} (variant may be missing the model — \
                     rebuild via crates/tvm-runtime-component/scripts/build-vits-variant.sh)",
                    prefix,
                    last_error()
                )));
            }
            Ok(Session::new(SessionRes {
                vm: RefCell::new(vm),
            }))
        }

        /// Handle-based load (Phase 6.1+ scaffold — dormant).
        ///
        /// Matches the `host:executorch-runtime.session::load-by-handle`
        /// contract shape; the wasm-side handle→bytes wiring against
        /// `tvm-wasmtime::SharedTvmHost` is a future pass.  Returning
        /// `internal-error` cleanly (as opposed to unimplemented!()) so
        /// callers who reach this arm get an actionable message
        /// instead of a trap.
        fn load_by_handle(_region_handle: u64, _len: u64) -> Result<Session, RuntimeError> {
            Err(RuntimeError::InternalError(
                "tvm-runtime-component::load_by_handle: PHASE 6.1+ REQUIRED — \
                 handle→bytes wire against tvm-wasmtime::SharedTvmHost not yet \
                 implemented in the wasm-side satisfier"
                    .into(),
            ))
        }

        /// Multi-region handle-based load (Phase 6.1+ scaffold — dormant).
        ///
        /// Sibling of `load_by_handle` for the >4 GiB lift; same
        /// dormant-stub posture — the multi-region concat is a
        /// host-side operation the current satisfier does not perform.
        fn load_by_handles(
            _handles: Vec<u64>,
            _lens: Vec<u64>,
        ) -> Result<Session, RuntimeError> {
            Err(RuntimeError::InternalError(
                "tvm-runtime-component::load_by_handles: PHASE 6.1+ REQUIRED — \
                 multi-region concat + handle→bytes wire not yet implemented"
                    .into(),
            ))
        }

        /// Run the session on the given positional inputs. Fully
        /// implemented against the C runtime — no scaffold caveats.
        /// Only reachable once `load` has succeeded, which requires the
        /// 13.6 composition step.
        fn run(&self, inputs: Vec<Tensor>) -> Result<Vec<Tensor>, RuntimeError> {
            let vm = *self.vm.borrow();
            if vm.is_null() {
                return Err(RuntimeError::InternalError(
                    "session::run called with a NULL VM handle".to_string(),
                ));
            }

            // ── Set inputs ────────────────────────────────────────────
            // Each input's shape lives in a Vec<i64> we keep alive for
            // the duration of this call. `TVM_RT_WASM_...SetInput`
            // copies data eagerly (zero-copy path only fires when
            // source and target devices match — for CPU-to-CPU this
            // is a memcpy), so the shape and payload just need to
            // outlive the call.
            // Both shape buffers AND the DLTensor structs need heap
            // storage that outlives ALL SetInput calls plus the Run
            // call. The port's `CopyTensorToRegister` does a zero-copy
            // handle store for CPU-to-CPU (dst_reg->value.v_handle =
            // source DLTensor*), so each DLTensor we hand in has to
            // remain valid until the VM reads its register during Run.
            // Two passes so the DLTensor Vec is fully populated (and
            // its final Vec capacity + backing storage established)
            // before we hand out interior pointers.
            let mut shape_holders: Vec<Vec<i64>> = Vec::with_capacity(inputs.len());
            let mut dl_tensors: Vec<DLTensor> = Vec::with_capacity(inputs.len());
            for tensor in inputs.iter() {
                shape_holders.push(tensor.shape.iter().map(|&d| d as i64).collect());
            }
            for (i, tensor) in inputs.iter().enumerate() {
                let (data_ptr, dtype, elem_count) = tensor_data_ptr(&tensor.data);
                if elem_count != expected_elem_count(&tensor.shape) {
                    return Err(RuntimeError::InvalidInput(format!(
                        "input {i}: element count {elem_count} does not \
                         match shape {:?}",
                        tensor.shape
                    )));
                }

                dl_tensors.push(DLTensor {
                    data: data_ptr as *mut c_void,
                    device: DLDevice {
                        device_type: K_DL_CPU,
                        device_id: 0,
                    },
                    ndim: tensor.shape.len() as i32,
                    dtype,
                    shape: shape_holders[i].as_mut_ptr(),
                    strides: std::ptr::null_mut(),
                    byte_offset: 0,
                });
            }
            for (i, dl) in dl_tensors.iter().enumerate() {
                let status = unsafe {
                    TVM_RT_WASM_RelaxVirtualMachineSetInput(
                        vm,
                        std::ptr::null(), // NULL func_name = "main"
                        i as c_uint,
                        dl as *const DLTensor,
                    )
                };
                if status != 0 {
                    return Err(RuntimeError::InvalidInput(format!(
                        "SetInput({i}) failed: {}",
                        last_error()
                    )));
                }
            }

            // ── Run ───────────────────────────────────────────────────
            let status =
                unsafe { TVM_RT_WASM_RelaxVirtualMachineRun(vm, std::ptr::null()) };
            if status != 0 {
                return Err(RuntimeError::ExecutionFailed(format!(
                    "Run failed: {}",
                    last_error()
                )));
            }

            // ── Get outputs ───────────────────────────────────────────
            // Two-pass per output: GetOutputShape (NULL out_shape) reads
            // ndim + dtype; allocate a WIT tensor of the right size;
            // second GetOutputShape fills the shape buffer; GetOutput
            // copies the payload. Landed on the port at commit `752d3e2`
            // per milestone-13-plan.md §4 13.6 Phase A.
            let num_out =
                unsafe { TVM_RT_WASM_RelaxVirtualMachineGetNumOutputs(vm, std::ptr::null()) };
            if num_out < 0 {
                return Err(RuntimeError::ExecutionFailed(format!(
                    "GetNumOutputs failed: {}",
                    last_error()
                )));
            }

            let mut outputs: Vec<Tensor> = Vec::with_capacity(num_out as usize);
            for idx in 0..(num_out as c_uint) {
                // Pass 1: learn ndim + dtype.
                let mut ndim: i32 = 0;
                let mut dtype = DLDataType {
                    code: 0,
                    bits: 0,
                    lanes: 0,
                };
                let status = unsafe {
                    TVM_RT_WASM_RelaxVirtualMachineGetOutputShape(
                        vm,
                        std::ptr::null(),
                        idx,
                        &mut ndim as *mut i32,
                        &mut dtype as *mut DLDataType,
                        std::ptr::null_mut(),
                        0,
                    )
                };
                if status != 0 {
                    return Err(RuntimeError::ExecutionFailed(format!(
                        "GetOutputShape({idx}) probe failed: {}",
                        last_error()
                    )));
                }
                if ndim < 0 {
                    return Err(RuntimeError::ExecutionFailed(format!(
                        "GetOutputShape({idx}) returned negative ndim {ndim}"
                    )));
                }

                // Pass 2: fill the shape buffer.
                let ndim_usize = ndim as usize;
                let mut shape_i64: Vec<i64> = vec![0i64; ndim_usize];
                let status = unsafe {
                    TVM_RT_WASM_RelaxVirtualMachineGetOutputShape(
                        vm,
                        std::ptr::null(),
                        idx,
                        &mut ndim as *mut i32,
                        std::ptr::null_mut(),
                        shape_i64.as_mut_ptr(),
                        ndim,
                    )
                };
                if status != 0 {
                    return Err(RuntimeError::ExecutionFailed(format!(
                        "GetOutputShape({idx}) fill failed: {}",
                        last_error()
                    )));
                }

                // WIT tensor shape is list<u32>; sanity-guard negatives.
                let shape_u32: Vec<u32> = shape_i64
                    .iter()
                    .map(|&d| if d < 0 { 0 } else { d as u32 })
                    .collect();
                let elem_count: usize = shape_i64
                    .iter()
                    .map(|&d| if d <= 0 { 1usize } else { d as usize })
                    .product();

                // Allocate the payload as a typed Vec matching dtype,
                // then hand its raw pointer to GetOutput. Keep the Vec
                // alive across the call by binding it to a local.
                let (data_variant, dl_data_ptr) =
                    match (dtype.code, dtype.bits, dtype.lanes) {
                        (K_DL_FLOAT, 32, 1) => {
                            let mut buf = vec![0f32; elem_count];
                            let p = buf.as_mut_ptr() as *mut c_void;
                            (OutputBuf::F32(buf), p)
                        }
                        (K_DL_FLOAT, 16, 1) => {
                            let mut buf = vec![0u16; elem_count];
                            let p = buf.as_mut_ptr() as *mut c_void;
                            (OutputBuf::F16(buf), p)
                        }
                        (K_DL_INT, 64, 1) => {
                            let mut buf = vec![0i64; elem_count];
                            let p = buf.as_mut_ptr() as *mut c_void;
                            (OutputBuf::I64(buf), p)
                        }
                        (K_DL_INT, 32, 1) => {
                            let mut buf = vec![0i32; elem_count];
                            let p = buf.as_mut_ptr() as *mut c_void;
                            (OutputBuf::I32(buf), p)
                        }
                        (K_DL_INT, 8, 1) => {
                            let mut buf = vec![0i8; elem_count];
                            let p = buf.as_mut_ptr() as *mut c_void;
                            (OutputBuf::I8(buf), p)
                        }
                        (K_DL_UINT, 8, 1) => {
                            let mut buf = vec![0u8; elem_count];
                            let p = buf.as_mut_ptr() as *mut c_void;
                            (OutputBuf::U8(buf), p)
                        }
                        (K_DL_UINT, 32, 1) => {
                            let mut buf = vec![0u32; elem_count];
                            let p = buf.as_mut_ptr() as *mut c_void;
                            (OutputBuf::U32(buf), p)
                        }
                        (code, bits, lanes) => {
                            return Err(RuntimeError::Unsupported(format!(
                                "output {idx}: dtype (code={code}, bits={bits}, \
                                 lanes={lanes}) not in the WIT tensor-data variant"
                            )));
                        }
                    };

                let mut dl_out = DLTensor {
                    data: dl_data_ptr,
                    device: DLDevice {
                        device_type: K_DL_CPU,
                        device_id: 0,
                    },
                    ndim,
                    dtype,
                    shape: shape_i64.as_mut_ptr(),
                    strides: std::ptr::null_mut(),
                    byte_offset: 0,
                };

                let status = unsafe {
                    TVM_RT_WASM_RelaxVirtualMachineGetOutput(
                        vm,
                        std::ptr::null(),
                        idx,
                        &mut dl_out as *mut DLTensor,
                    )
                };
                if status != 0 {
                    return Err(RuntimeError::ExecutionFailed(format!(
                        "GetOutput({idx}) failed: {}",
                        last_error()
                    )));
                }

                let data = match data_variant {
                    OutputBuf::F32(v) => TensorData::Float32(v),
                    OutputBuf::F16(v) => TensorData::Float16(v),
                    OutputBuf::I64(v) => TensorData::Int64(v),
                    OutputBuf::I32(v) => TensorData::Int32(v),
                    OutputBuf::I8(v) => TensorData::Int8(v),
                    OutputBuf::U8(v) => TensorData::Uint8(v),
                    OutputBuf::U32(v) => TensorData::Uint32(v),
                };
                outputs.push(Tensor {
                    shape: shape_u32,
                    data,
                });
                // shape_i64 still owned here — its pointer only had to
                // outlive the SetOutput call above.
                drop(shape_i64);
            }
            Ok(outputs)
        }
    }

    /// Local, private buffer discriminant matching WIT's `tensor-data`
    /// variant. Used only to keep the payload Vec alive across the
    /// `GetOutput` C call while the DLTensor holds a raw pointer into
    /// it; converted to the WIT variant immediately after the copy
    /// returns.
    enum OutputBuf {
        F32(Vec<f32>),
        F16(Vec<u16>),
        I64(Vec<i64>),
        I32(Vec<i32>),
        I8(Vec<i8>),
        U8(Vec<u8>),
        // M14 follow-on. Symmetric to the input-side Uint32 variant.
        // No VITS graph produces uint32 outputs today; kept present so
        // the (K_DL_UINT, 32) branch can materialise a well-typed WIT
        // value if a future graph emits one.
        U32(Vec<u32>),
    }

    /// Map a WIT `tensor-data` variant to `(payload_ptr, dtype,
    /// element_count)`. The payload pointer is into the WIT-owned
    /// `Vec<T>`; caller must keep the `TensorData` alive across the
    /// SetInput call.
    fn tensor_data_ptr(data: &TensorData) -> (*const u8, DLDataType, usize) {
        match data {
            TensorData::Float32(v) => (
                v.as_ptr() as *const u8,
                DLDataType {
                    code: K_DL_FLOAT,
                    bits: 32,
                    lanes: 1,
                },
                v.len(),
            ),
            TensorData::Float16(v) => (
                v.as_ptr() as *const u8,
                DLDataType {
                    code: K_DL_FLOAT,
                    bits: 16,
                    lanes: 1,
                },
                v.len(),
            ),
            TensorData::Int32(v) => (
                v.as_ptr() as *const u8,
                DLDataType {
                    code: K_DL_INT,
                    bits: 32,
                    lanes: 1,
                },
                v.len(),
            ),
            TensorData::Int64(v) => (
                v.as_ptr() as *const u8,
                DLDataType {
                    code: K_DL_INT,
                    bits: 64,
                    lanes: 1,
                },
                v.len(),
            ),
            TensorData::Uint8(v) => (
                v.as_ptr() as *const u8,
                DLDataType {
                    code: K_DL_UINT,
                    bits: 8,
                    lanes: 1,
                },
                v.len(),
            ),
            TensorData::Int8(v) => (
                v.as_ptr() as *const u8,
                DLDataType {
                    code: K_DL_INT,
                    bits: 8,
                    lanes: 1,
                },
                v.len(),
            ),
            // M14 follow-on. WIT variant added to bridge the
            // full-WebGPU encoder tar's `tokens: uint32` declared input
            // dtype. Storage layout identical to Int32 (four bytes per
            // element) — only the DLDataType tag differs: TVM's
            // vm.builtin.check_tensor_info in the WebGPU tar wants
            // `code=1 bits=32` (K_DL_UINT) rather than `code=0 bits=32`
            // (K_DL_INT).
            TensorData::Uint32(v) => (
                v.as_ptr() as *const u8,
                DLDataType {
                    code: K_DL_UINT,
                    bits: 32,
                    lanes: 1,
                },
                v.len(),
            ),
        }
    }

    /// Product of the shape dimensions — the number of scalar elements
    /// a tensor of that shape should contain. A `shape: []` (rank-0
    /// scalar) yields 1.
    fn expected_elem_count(shape: &[u32]) -> usize {
        shape.iter().map(|&d| d as usize).product::<usize>().max(1)
    }

    // See crates/phonemizer-provider-piper/src/lib.rs for the full
    // rationale — the wit-bindgen `export!` macro's `#[export_name]`
    // stubs sit inside a `const _: () = { ... }` that the native linker
    // doesn't retain, so rustc's cdylib `-u <symbol>` flags become
    // `<initial-undefines>` on macOS. Gating on `target_arch = "wasm32"`
    // keeps the wasm build byte-identical while unbreaking the native
    // cdylib link. Redundant here inside the `target_family = "wasm"`
    // module, but kept for parity with the reference crate so a copy-
    // paste refactor doesn't drop the guard.
    #[cfg(target_arch = "wasm32")]
    bindings::export!(Component with_types_in bindings);
}
