//! wit-bindgen-driven WAMR host implementation of
//! `wasmcm:host/core-engine`.
//!
//! Sibling of [`hosts/rust-cm`](../rust-cm) (wasmtime backend). Same
//! `bindings::wasmcm::host::core_engine::Host` trait shape; different
//! backend for the resource bodies.
//!
//! ## Three design decisions (ADR-013 Blockers)
//!
//! 1. **Missing SDK surface** — [`ffi`] wraps the raw `wamr-sys`
//!    symbols the SDK does not expose yet (memory helpers, address
//!    translation, memory grow). Path (b) from the ADR.
//!
//! 2. **Import model** — [`dispatcher::DispatcherPool`] reserves
//!    [`dispatcher::POOL_SIZE`] native-symbol slots at engine init and
//!    dispatches each into a runtime-owned callback table by index.
//!    Path (a) from the ADR.
//!
//! 3. **CM topology** — this crate depends on `wasmtime` purely as
//!    the Component Model composition tool. wasmtime parses
//!    `adapter-wasm-cm.wasm`, extracts the core modules, and hands the
//!    cores to WAMR for execution. Path (A) from the ADR.
//!
//! See the crate `README.md` for the full picture.

#![warn(missing_docs)]

use wasmtime::component::{Linker, Resource, ResourceTable};

pub mod dispatcher;
pub mod ffi;
pub mod resources;

pub use dispatcher::{new_dispatcher_registry, ActiveDispatcher, DispatcherPool, DispatcherRegistry, POOL_SIZE};

use resources::{
    WamrFunctionRef, WamrGlobalRef, WamrGuestDispatch, WamrInstance, WamrMemoryRef, WamrModule,
    WamrTableRef,
};

/// wit-bindgen output — `bindings::wasmcm::host::core_engine` +
/// `component_runtime` + `types`. Same world (`wasmcm-host-full`) as
/// `hosts/rust-cm` so the two crates present identical WIT surfaces.
pub mod bindings {
    // The wasmtime bindgen macro emits ~25 undocumented items per WIT
    // interface it processes. Silence `missing_docs` locally rather
    // than at the crate lint level so the rest of the crate still
    // gets the workspace lint.
    #![allow(missing_docs)]
    wasmtime::component::bindgen!({
        path: "wit",
        world: "wasmcm-host-full",
    });
}

use bindings::wasmcm::host::core_engine as ce;

// ---------------------------------------------------------------------------
// Public trait — modeled after `hosts/rust-cm::CoreEngineView`.
// ---------------------------------------------------------------------------

/// State a caller's store-data type must expose to satisfy the host
/// trait bounds. Mirror of the `CoreEngineView` in `hosts/rust-cm`.
///
/// The `engine()` method returns the wasmtime engine used purely for
/// CM composition — WAMR itself is a process singleton (see
/// [`resources`] module docs) and does not appear in the trait.
pub trait WamrCoreEngineView: Send {
    /// The wasmtime engine used to compose the outer component. Only
    /// touched at CM link/parse time; WAMR runs the cores.
    fn engine(&self) -> &wasmtime::Engine;
    /// The caller's resource table. Same shape as the rust-cm crate.
    fn table(&mut self) -> &mut ResourceTable;
    /// Optional dispatcher registry. When present, function-binding
    /// imports on `Host::instantiate` route through the currently-
    /// registered dispatcher. When absent, they return `Unsupported`.
    fn dispatcher_registry(&self) -> Option<DispatcherRegistry> {
        None
    }
    /// Optional handle to the process-global [`DispatcherPool`]. When
    /// present, dispatcher-callback reservation goes through the pool
    /// (ADR-013 Blocker 2). When absent, function-binding imports
    /// return `Unsupported`.
    fn dispatcher_pool(&self) -> Option<std::sync::Arc<DispatcherPool>> {
        None
    }
}

/// Install the WAMR host trait implementation on a wasmtime Linker.
///
/// Function-binding imports are supported when `T::dispatcher_registry`
/// AND `T::dispatcher_pool` both return `Some`.
///
/// # Errors
///
/// Returns any wasmtime error surfaced during linker registration.
pub fn add_to_linker<T: WamrCoreEngineView + 'static>(
    linker: &mut Linker<T>,
) -> wasmtime::Result<()> {
    ce::add_to_linker::<T, WamrCoreEngineHost>(linker, |state: &mut T| {
        let engine = state.engine().clone();
        let dispatcher = state.dispatcher_registry();
        let pool = state.dispatcher_pool();
        let table = state.table();
        WamrCoreEngineHostView {
            engine,
            table,
            dispatcher,
            pool,
        }
    })
}

/// Marker for wit-bindgen's `HasData` trait — projects the caller's
/// store-state into a `WamrCoreEngineHostView<'a>` per bindgen call.
pub struct WamrCoreEngineHost;

impl wasmtime::component::HasData for WamrCoreEngineHost {
    type Data<'a> = WamrCoreEngineHostView<'a>;
}

/// The view projected by [`add_to_linker`] into the wit-bindgen trait
/// impl. Holds only the bits the trait bodies need — mirroring
/// `hosts/rust-cm`'s `CoreEngineHostView`.
pub struct WamrCoreEngineHostView<'a> {
    /// The wasmtime engine used for CM composition (Blocker 3A).
    pub engine: wasmtime::Engine,
    /// The caller's resource table.
    pub table: &'a mut ResourceTable,
    /// Optional dispatcher registry — see [`WamrCoreEngineView::dispatcher_registry`].
    pub dispatcher: Option<DispatcherRegistry>,
    /// Optional dispatcher pool — see [`WamrCoreEngineView::dispatcher_pool`].
    pub pool: Option<std::sync::Arc<DispatcherPool>>,
}

// ---------------------------------------------------------------------------
// Resource<T> rep casts (identical shape to rust-cm).
// ---------------------------------------------------------------------------

fn to_wrapper<From, To>(r: &Resource<From>) -> Resource<To> {
    Resource::<To>::new_own(r.rep())
}

// ---------------------------------------------------------------------------
// Error mapping helpers.
// ---------------------------------------------------------------------------

#[allow(dead_code)]
fn compile_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Compile(e.to_string())
}

#[allow(dead_code)]
fn uninstantiable_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Uninstantiable(e.to_string())
}

#[allow(dead_code)]
fn io_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Io(e.to_string())
}

#[allow(dead_code)]
fn trap_err(e: impl std::fmt::Display) -> ce::Error {
    ce::Error::Trap(ce::TrapCode::Other(e.to_string()))
}

#[allow(dead_code)]
fn handle_err(_e: impl std::fmt::Display) -> ce::Error {
    ce::Error::InvalidHandle
}

fn unsupported(msg: &str) -> ce::Error {
    ce::Error::UnsupportedFeature(msg.to_string())
}

/// Map a [`ffi::FfiError`] into the WIT-side `ce::Error`. Address
/// translation and out-of-bounds hits become `Trap(MemoryOutOfBounds)`;
/// everything else surfaces as `UnsupportedFeature` (or `Io` when it's
/// clearly a build-config issue).
#[allow(dead_code)]
fn ffi_to_ce_err(e: ffi::FfiError) -> ce::Error {
    match e {
        ffi::FfiError::OutOfBounds { .. } => ce::Error::Trap(ce::TrapCode::MemoryOutOfBounds),
        ffi::FfiError::NotBuilt => ce::Error::UnsupportedFeature(
            "hosts/wamr-cm built without --features wamr; enable it for this op".into(),
        ),
        ffi::FfiError::WamrCall { call, detail } => {
            ce::Error::UnsupportedFeature(format!("WAMR C call {call} unavailable: {detail}"))
        }
    }
}

/// Bridge a bare-kind `ImportExportKind` into a WIT `ExternalType`
/// carrying default-valued type-detail arms. The v1.0.0 `wamr-sys`
/// tag does NOT expose the detailed-type union on `wasm_import_type`
/// / `wasm_export_type`; callers relying on precise arities should
/// re-parse the module themselves. See ADR-013 Blocker 1.
#[allow(dead_code)]
fn kind_to_external_type(k: ffi::reflection::ImportExportKind) -> ce::ExternalType {
    use ffi::reflection::ImportExportKind as K;
    match k {
        K::Function => ce::ExternalType::Function(ce::FuncType {
            params: Vec::new(),
            results: Vec::new(),
        }),
        K::Memory => ce::ExternalType::Memory(ce::MemoryType {
            min_pages: 0,
            max_pages: None,
            shared: false,
            is64: false,
        }),
        K::Table => ce::ExternalType::Table(ce::TableType {
            element: ce::CoreValType::Funcref,
            min: 0,
            max: None,
        }),
        K::Global => ce::ExternalType::Global(ce::GlobalType {
            content: ce::CoreValType::I32,
            mutable: false,
        }),
    }
}

// ---------------------------------------------------------------------------
// wit-bindgen trait impl.
//
// Every op falls into one of three categories:
//   * **Covered by wamr-rust-sdk** — real body under `--features wamr`;
//     returns `Unsupported` under default.
//   * **ADR-013 Blocker 1 (missing SDK surface)** — returns
//     `Unsupported` with a diagnostic naming the blocker, in both
//     builds. Follow-up landing wires the [`ffi`] helpers.
//   * **Legitimately unsupported** — funcref/externref crossing the
//     WIT boundary; table-grow/get/set. Matches rust-cm behavior.
// ---------------------------------------------------------------------------

impl ce::Host for WamrCoreEngineHostView<'_> {
    fn query_engine_capabilities(&mut self) -> ce::EngineCapabilities {
        // WAMR interpreter default feature set. `simd` / `gc` /
        // `memory64` / `tail-call` all flip on with the JIT + explicit
        // build flags — reported false for the safe (interp) minimum.
        ce::EngineCapabilities {
            multi_value: true,
            reference_types: true,
            bulk_memory: true,
            multi_memory: false,
            memory64: false,
            function_references: false,
            gc: false,
            exceptions: false,
            threads: false,
            simd: false,
            tail_call: false,
        }
    }

    #[cfg(feature = "wamr")]
    fn compile(&mut self, bytes: Vec<u8>) -> Result<Resource<ce::Module>, ce::Error> {
        resources::ensure_thread_env();
        let rt = resources::wamr_runtime().map_err(compile_err)?;
        // The SDK's Module holds a `&Runtime` lifetime; we launder it
        // to `'static` because the runtime is a process singleton that
        // cannot be dropped while any handle is live.
        let module = wamr_rust_sdk::module::Module::from_vec(rt, bytes, "core-module")
            .map_err(|e| compile_err(format!("{e:?}")))?;
        // SAFETY: `module` borrows a `&'runtime Runtime`, but the
        // runtime is a process-global `OnceLock` that never gets
        // dropped. Casting the borrow to `'static` is sound.
        let module: wamr_rust_sdk::module::Module<'static> =
            unsafe { core::mem::transmute(module) };
        let handle = self
            .table
            .push(WamrModule { inner: module })
            .map_err(io_err)?;
        Ok(to_wrapper::<WamrModule, ce::Module>(&handle))
    }

    #[cfg(not(feature = "wamr"))]
    fn compile(&mut self, _bytes: Vec<u8>) -> Result<Resource<ce::Module>, ce::Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; compile requires the WAMR SDK. \
             Enable the `wamr` feature and rebuild.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn module_imports(
        &mut self,
        m: Resource<ce::Module>,
    ) -> Vec<(ce::ImportKey, ce::ExternalType)> {
        let key = to_wrapper::<ce::Module, WamrModule>(&m);
        let Ok(module) = self.table.get(&key) else {
            return Vec::new();
        };
        let module_ptr = module.inner.get_inner_module();
        let Ok(items) = ffi::reflection::module_imports(module_ptr) else {
            return Vec::new();
        };
        items
            .into_iter()
            .map(|it| {
                let key = ce::ImportKey {
                    module: it.module_name,
                    name: it.name,
                };
                (key, kind_to_external_type(it.kind))
            })
            .collect()
    }

    #[cfg(not(feature = "wamr"))]
    fn module_imports(
        &mut self,
        _m: Resource<ce::Module>,
    ) -> Vec<(ce::ImportKey, ce::ExternalType)> {
        // Default build: no WAMR C sources linked; enumeration returns
        // an empty list. Under `--features wamr` this is wired to
        // `ffi::reflection::module_imports`.
        Vec::new()
    }

    #[cfg(feature = "wamr")]
    fn module_exports(&mut self, m: Resource<ce::Module>) -> Vec<(String, ce::ExternalType)> {
        let key = to_wrapper::<ce::Module, WamrModule>(&m);
        let Ok(module) = self.table.get(&key) else {
            return Vec::new();
        };
        let module_ptr = module.inner.get_inner_module();
        let Ok(items) = ffi::reflection::module_exports(module_ptr) else {
            return Vec::new();
        };
        items
            .into_iter()
            .map(|it| (it.name, kind_to_external_type(it.kind)))
            .collect()
    }

    #[cfg(not(feature = "wamr"))]
    fn module_exports(&mut self, _m: Resource<ce::Module>) -> Vec<(String, ce::ExternalType)> {
        // Default build: see `module_imports`.
        Vec::new()
    }

    fn instantiate(
        &mut self,
        _m: Resource<ce::Module>,
        imports: Vec<ce::ExternImport>,
    ) -> Result<Resource<ce::Instance>, ce::Error> {
        // Function-binding imports require the dispatcher pool AND
        // registry to be present (ADR-013 Blocker 2). If either is
        // missing, error early with a clear diagnostic before touching
        // WAMR.
        let function_bindings_present = imports
            .iter()
            .any(|i| matches!(i.binding, ce::ExternBinding::Function(_)));
        if function_bindings_present {
            if self.dispatcher.is_none() || self.pool.is_none() {
                return Err(unsupported(
                    "function-binding imports require both dispatcher_registry() and \
                     dispatcher_pool() to return Some(...); override them on your store state \
                     — see ADR-013 Blocker 2.",
                ));
            }
            // Overflow check up-front so the caller sees pool exhaustion
            // as a clean linker error, not a nested trap.
            //
            // NOTE: the reservation itself + native-symbol registration
            // are the follow-up landing; this scaffold surfaces the
            // shape.
        }

        #[cfg(feature = "wamr")]
        {
            resources::ensure_thread_env();
            let m_key = to_wrapper::<ce::Module, WamrModule>(&_m);
            let module = self.table.get(&m_key).map_err(handle_err)?;
            let inst = wamr_rust_sdk::instance::Instance::new_with_args(
                &module.inner,
                /* stack_size */ 64 * 1024,
                /* heap_size  */ 64 * 1024,
            )
            .map_err(|e| uninstantiable_err(format!("{e:?}")))?;
            let handle = self
                .table
                .push(WamrInstance { inner: inst })
                .map_err(io_err)?;
            Ok(to_wrapper::<WamrInstance, ce::Instance>(&handle))
        }

        #[cfg(not(feature = "wamr"))]
        {
            Err(unsupported(
                "hosts/wamr-cm built without --features wamr; instantiate requires the WAMR SDK.",
            ))
        }
    }

    fn instance_export_func(
        &mut self,
        _i: Resource<ce::Instance>,
        _name: String,
    ) -> Result<Option<Resource<ce::Function>>, ce::Error> {
        #[cfg(feature = "wamr")]
        {
            resources::ensure_thread_env();
            let i_key = to_wrapper::<ce::Instance, WamrInstance>(&_i);
            let inst_ref = self.table.get(&i_key).map_err(handle_err)?;
            // The SDK's `Function::find_export_func` borrows the
            // Instance; we clone the SDK handle so the FunctionRef can
            // own its own copy of the Instance for later `call`s.
            let inst_clone = inst_ref.inner.clone();
            match wamr_rust_sdk::function::Function::find_export_func(&inst_clone, &_name) {
                Ok(func) => {
                    let handle = self
                        .table
                        .push(WamrFunctionRef {
                            instance: inst_clone,
                            func,
                        })
                        .map_err(io_err)?;
                    Ok(Some(to_wrapper::<WamrFunctionRef, ce::Function>(&handle)))
                }
                Err(_) => Ok(None),
            }
        }
        #[cfg(not(feature = "wamr"))]
        {
            Err(unsupported(
                "hosts/wamr-cm built without --features wamr; instance-export-func requires the WAMR SDK.",
            ))
        }
    }

    #[cfg(feature = "wamr")]
    fn instance_export_memory(
        &mut self,
        i: Resource<ce::Instance>,
        _name: String,
    ) -> Result<Option<Resource<ce::Memory>>, ce::Error> {
        // WAMR's v1.0.0 `wamr-sys` tag has no `wasm_runtime_get_memory`,
        // but every module instance always exposes exactly one default
        // memory reachable through `wasm_runtime_addr_app_to_native`.
        // For adapter-wasm-cm and every guest we ship today the memory
        // export we care about IS that default memory, so returning a
        // handle to it satisfies the CM runtime's `instance-export-
        // memory` contract in the single-memory case.
        //
        // Multi-memory guests would need `wasm_runtime_get_memory` in
        // wamr-sys — ADR-013 Blocker 1 follow-up.
        resources::ensure_thread_env();
        let parent_rep = i.rep();
        let i_key = to_wrapper::<ce::Instance, WamrInstance>(&i);
        let inst = self.table.get(&i_key).map_err(handle_err)?;
        let instance_ptr = inst.inner.get_inner_instance();
        let handle = self
            .table
            .push(WamrMemoryRef {
                instance_ptr,
                parent_instance_rep: parent_rep,
            })
            .map_err(io_err)?;
        Ok(Some(to_wrapper::<WamrMemoryRef, ce::Memory>(&handle)))
    }

    #[cfg(not(feature = "wamr"))]
    fn instance_export_memory(
        &mut self,
        _i: Resource<ce::Instance>,
        _name: String,
    ) -> Result<Option<Resource<ce::Memory>>, ce::Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; instance-export-memory \
             requires the WAMR SDK.",
        ))
    }

    fn instance_export_table(
        &mut self,
        _i: Resource<ce::Instance>,
        _name: String,
    ) -> Result<Option<Resource<ce::Table>>, ce::Error> {
        Err(unsupported(
            "instance-export-table requires wamr-sys wasm_runtime_get_export_table_inst \
             — not present in wamr-sys v1.0.0 (ADR-013 Blocker 1 follow-up).",
        ))
    }

    fn instance_export_global(
        &mut self,
        _i: Resource<ce::Instance>,
        _name: String,
    ) -> Result<Option<Resource<ce::Global>>, ce::Error> {
        Err(unsupported(
            "instance-export-global requires wamr-sys wasm_runtime_get_export_global_inst \
             — not present in wamr-sys v1.0.0 (ADR-013 Blocker 1 follow-up).",
        ))
    }

    fn func_type_of(&mut self, _f: Resource<ce::Function>) -> ce::FuncType {
        // Non-Result WIT signature; on default build return an empty
        // FuncType and rely on the caller to notice the mismatch. Under
        // `--features wamr` this can call the SDK's newly-exposed
        // `wasm_func_get_param_types` (present in the fork).
        //
        // Deferred to the Blocker 1 landing.
        ce::FuncType {
            params: Vec::new(),
            results: Vec::new(),
        }
    }

    fn call(
        &mut self,
        _f: Resource<ce::Function>,
        _args: Vec<ce::CoreValue>,
    ) -> Result<Vec<ce::CoreValue>, ce::Error> {
        #[cfg(feature = "wamr")]
        {
            resources::ensure_thread_env();
            let f_key = to_wrapper::<ce::Function, WamrFunctionRef>(&_f);
            let fr = self.table.get(&f_key).map_err(handle_err)?;
            // Marshal `ce::CoreValue` → `wamr_rust_sdk::value::WasmValue`.
            let mut params: Vec<wamr_rust_sdk::value::WasmValue> = Vec::with_capacity(_args.len());
            for a in _args {
                params.push(match a {
                    ce::CoreValue::I32(x) => wamr_rust_sdk::value::WasmValue::I32(x),
                    ce::CoreValue::I64(x) => wamr_rust_sdk::value::WasmValue::I64(x),
                    ce::CoreValue::F32(x) => wamr_rust_sdk::value::WasmValue::F32(x),
                    ce::CoreValue::F64(x) => wamr_rust_sdk::value::WasmValue::F64(x),
                    ce::CoreValue::V128((lo, hi)) => {
                        let v = u128::from(lo) | (u128::from(hi) << 64);
                        wamr_rust_sdk::value::WasmValue::V128(v as i128)
                    }
                    ce::CoreValue::Funcref(_) | ce::CoreValue::Externref(_) => {
                        return Err(unsupported(
                            "funcref/externref values across the WIT boundary",
                        ));
                    }
                });
            }
            let results = fr
                .func
                .call(&fr.instance, &params)
                .map_err(|e| trap_err(format!("{e:?}")))?;
            // The SDK returns a single WasmValue today; wrap it.
            let out = vec![match results {
                wamr_rust_sdk::value::WasmValue::I32(x) => ce::CoreValue::I32(x),
                wamr_rust_sdk::value::WasmValue::I64(x) => ce::CoreValue::I64(x),
                wamr_rust_sdk::value::WasmValue::F32(x) => ce::CoreValue::F32(x),
                wamr_rust_sdk::value::WasmValue::F64(x) => ce::CoreValue::F64(x),
                wamr_rust_sdk::value::WasmValue::V128(v) => {
                    let raw = v as u128;
                    ce::CoreValue::V128((raw as u64, (raw >> 64) as u64))
                }
                wamr_rust_sdk::value::WasmValue::Void => {
                    return Ok(Vec::new());
                }
            }];
            Ok(out)
        }
        #[cfg(not(feature = "wamr"))]
        {
            Err(unsupported(
                "hosts/wamr-cm built without --features wamr; call requires the WAMR SDK.",
            ))
        }
    }

    fn memory_type_of(&mut self, _m: Resource<ce::Memory>) -> ce::MemoryType {
        // Blocker 1 — no SDK surface today.
        ce::MemoryType {
            min_pages: 0,
            max_pages: None,
            shared: false,
            is64: false,
        }
    }

    fn memory_size_pages(&mut self, _m: Resource<ce::Memory>) -> u64 {
        0
    }

    fn memory_grow(
        &mut self,
        _m: Resource<ce::Memory>,
        _delta_pages: u64,
    ) -> Result<u64, ce::Error> {
        // `wasm_runtime_enlarge_memory` is not exposed by the pinned
        // wamr-sys v1.0.0 tag — see ADR-013 Blocker 1 follow-up.
        Err(unsupported(
            "memory-grow requires wamr-sys wasm_runtime_enlarge_memory \
             (not present in v1.0.0) — ADR-013 Blocker 1 follow-up.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn memory_read(
        &mut self,
        m: Resource<ce::Memory>,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, ce::Error> {
        let key = to_wrapper::<ce::Memory, WamrMemoryRef>(&m);
        let mr = self.table.get(&key).map_err(handle_err)?;
        ffi::memory_read(mr.instance_ptr, offset, length).map_err(ffi_to_ce_err)
    }

    #[cfg(not(feature = "wamr"))]
    fn memory_read(
        &mut self,
        _m: Resource<ce::Memory>,
        _offset: u64,
        _length: u64,
    ) -> Result<Vec<u8>, ce::Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; memory-read requires the WAMR SDK.",
        ))
    }

    #[cfg(feature = "wamr")]
    fn memory_write(
        &mut self,
        m: Resource<ce::Memory>,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<(), ce::Error> {
        let key = to_wrapper::<ce::Memory, WamrMemoryRef>(&m);
        let mr = self.table.get(&key).map_err(handle_err)?;
        ffi::memory_write(mr.instance_ptr, offset, &bytes).map_err(ffi_to_ce_err)
    }

    #[cfg(not(feature = "wamr"))]
    fn memory_write(
        &mut self,
        _m: Resource<ce::Memory>,
        _offset: u64,
        _bytes: Vec<u8>,
    ) -> Result<(), ce::Error> {
        Err(unsupported(
            "hosts/wamr-cm built without --features wamr; memory-write requires the WAMR SDK.",
        ))
    }

    fn memory_read_u8(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<u8, ce::Error> {
        Ok(self.memory_read(m, o, 1)?[0])
    }
    fn memory_read_u16(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<u16, ce::Error> {
        let b = self.memory_read(m, o, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn memory_read_u32(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<u32, ce::Error> {
        let b = self.memory_read(m, o, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn memory_read_u64(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<u64, ce::Error> {
        let b = self.memory_read(m, o, 8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn memory_read_f32(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<f32, ce::Error> {
        Ok(f32::from_bits(self.memory_read_u32(m, o)?))
    }
    fn memory_read_f64(&mut self, m: Resource<ce::Memory>, o: u64) -> Result<f64, ce::Error> {
        Ok(f64::from_bits(self.memory_read_u64(m, o)?))
    }

    fn memory_write_u8(&mut self, m: Resource<ce::Memory>, o: u64, v: u8) -> Result<(), ce::Error> {
        self.memory_write(m, o, vec![v])
    }
    fn memory_write_u16(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: u16,
    ) -> Result<(), ce::Error> {
        self.memory_write(m, o, v.to_le_bytes().to_vec())
    }
    fn memory_write_u32(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: u32,
    ) -> Result<(), ce::Error> {
        self.memory_write(m, o, v.to_le_bytes().to_vec())
    }
    fn memory_write_u64(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: u64,
    ) -> Result<(), ce::Error> {
        self.memory_write(m, o, v.to_le_bytes().to_vec())
    }
    fn memory_write_f32(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: f32,
    ) -> Result<(), ce::Error> {
        self.memory_write_u32(m, o, v.to_bits())
    }
    fn memory_write_f64(
        &mut self,
        m: Resource<ce::Memory>,
        o: u64,
        v: f64,
    ) -> Result<(), ce::Error> {
        self.memory_write_u64(m, o, v.to_bits())
    }

    fn table_type_of(&mut self, _t: Resource<ce::Table>) -> ce::TableType {
        ce::TableType {
            element: ce::CoreValType::Funcref,
            min: 0,
            max: None,
        }
    }

    fn table_size(&mut self, _t: Resource<ce::Table>) -> u32 {
        0
    }

    fn table_grow(
        &mut self,
        _t: Resource<ce::Table>,
        _delta: u32,
        _init: ce::CoreValue,
    ) -> Result<u32, ce::Error> {
        Err(unsupported(
            "table-grow requires funcref/externref construction — same status as hosts/rust-cm.",
        ))
    }

    fn table_get(
        &mut self,
        _t: Resource<ce::Table>,
        _i: u32,
    ) -> Result<ce::CoreValue, ce::Error> {
        Err(unsupported(
            "table-get returns funcref/externref which don't cross the WIT boundary — deferred.",
        ))
    }

    fn table_set(
        &mut self,
        _t: Resource<ce::Table>,
        _i: u32,
        _v: ce::CoreValue,
    ) -> Result<(), ce::Error> {
        Err(unsupported(
            "table-set requires funcref/externref construction — deferred.",
        ))
    }

    fn global_type_of(&mut self, _g: Resource<ce::Global>) -> ce::GlobalType {
        ce::GlobalType {
            content: ce::CoreValType::I32,
            mutable: false,
        }
    }

    fn global_get(&mut self, _g: Resource<ce::Global>) -> ce::CoreValue {
        ce::CoreValue::I32(0)
    }

    fn global_set(
        &mut self,
        _g: Resource<ce::Global>,
        _v: ce::CoreValue,
    ) -> Result<(), ce::Error> {
        // Needs both `wasm_runtime_get_export_global_inst` (to acquire
        // the handle at export-lookup time) and direct write into the
        // `wasm_global_inst_t.global_data` field; neither is exposed
        // by wamr-sys v1.0.0 — see ADR-013 Blocker 1 follow-up.
        Err(unsupported(
            "global-set requires wamr-sys wasm_runtime_get_export_global_inst \
             (not present in v1.0.0) — ADR-013 Blocker 1 follow-up.",
        ))
    }
}

// ---------------------------------------------------------------------------
// Resource-drop hosts.
// ---------------------------------------------------------------------------

impl ce::HostModule for WamrCoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Module>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Module, WamrModule>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostInstance for WamrCoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Instance>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Instance, WamrInstance>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostFunction for WamrCoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Function>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Function, WamrFunctionRef>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostMemory for WamrCoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Memory>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Memory, WamrMemoryRef>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostTable for WamrCoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Table>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Table, WamrTableRef>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
impl ce::HostGlobal for WamrCoreEngineHostView<'_> {
    fn drop(&mut self, rep: Resource<ce::Global>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::Global, WamrGlobalRef>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}

impl ce::HostGuestDispatch for WamrCoreEngineHostView<'_> {
    fn new(
        &mut self,
        dispatcher_instance: Resource<ce::Instance>,
        export_name: String,
    ) -> Resource<ce::GuestDispatch> {
        // Register the ambient dispatcher so subsequent instantiate
        // calls with function-binding imports can look it up. Signature
        // validation is deferred until we have a WAMR-side
        // `wasm_func_get_param_types` binding.
        let instance_rep = dispatcher_instance.rep();
        if let Some(registry) = &self.dispatcher {
            if let Ok(mut slot) = registry.lock() {
                *slot = Some(ActiveDispatcher {
                    instance_rep,
                    export_name: export_name.clone(),
                });
            }
        }
        let gd = WamrGuestDispatch {
            dispatcher_instance_rep: instance_rep,
            export_name,
        };
        match self.table.push(gd) {
            Ok(handle) => to_wrapper::<WamrGuestDispatch, ce::GuestDispatch>(&handle),
            Err(_) => Resource::new_own(0),
        }
    }
    fn drop(&mut self, rep: Resource<ce::GuestDispatch>) -> wasmtime::Result<()> {
        let key = to_wrapper::<ce::GuestDispatch, WamrGuestDispatch>(&rep);
        let _ = self.table.delete(key);
        Ok(())
    }
}
