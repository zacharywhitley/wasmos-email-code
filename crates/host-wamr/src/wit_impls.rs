//! wasmtime `host:wamr` linker glue — bindgen'd `Host` trait impls.
//!
//! Each `impl host::wamr::…::Host for HostState` thin-wraps one of the
//! portable free functions in `sdk.rs` or `natives.rs`, mapping WIT
//! resource handles / value variants into the crate's SDK-side shapes
//! and back. Nothing here reaches into WAMR directly — the bindgen
//! block itself lives at the crate root so its generated modules
//! (`host::wamr::…`, `wasmos::host::…`, `tegmentum::common::…`) resolve
//! from every sibling file.
//!
//! Also owns the two error-mapping helpers reused by every impl
//! (`err` / `wt` for `ResourceTable` failures, `portable_err` for
//! `WamrError` → bindgen `Error`) and the process-wide
//! `add_to_linker` — the public entry point native embedders call to
//! register every `host:wamr` interface plus the ADR-0004 / ADR-0007
//! Layer-1 uniform host primitives on a wasmtime component linker.

use crate::{
    host, instance_find_export, instance_new, is_aot, module_export_names, module_from_bytes,
    module_import_names, module_set_wasi_ctx, native_symbol_register, runtime_new, tegmentum,
    wasmos, ExecMode, HostState, NativeSignature, ValType, WamrError, WamrFunction, WamrInstance,
    WamrModule, WamrRuntime, WamrValue, WasiCtx,
};
#[cfg(feature = "wamr")]
use crate::function_call;
use wasmtime::component::{HasData, Resource};

/// HasData marker so the bindgen'd `add_to_linker` calls can route
/// `T` (the linker's state type) back to a `&mut HostState`.
pub struct HostData;

impl HasData for HostData {
    type Data<'a> = &'a mut HostState;
}

// ---- types ----

impl host::wamr::types::Host for HostState {}

// ---- runtime ----

impl host::wamr::runtime::Host for HostState {}

impl host::wamr::runtime::HostRuntime for HostState {
    fn new(&mut self, config: host::wamr::runtime::RuntimeConfig) -> Resource<WamrRuntime> {
        let mode = match config.exec_mode {
            host::wamr::runtime::ExecMode::Interpreter => ExecMode::Interpreter,
            host::wamr::runtime::ExecMode::FastInterp => ExecMode::FastInterp,
            host::wamr::runtime::ExecMode::Aot => ExecMode::Aot,
            host::wamr::runtime::ExecMode::Jit => ExecMode::Jit,
        };
        let rt = runtime_new(mode, config.heap_size, config.stack_size);
        self.table.push(rt).expect("runtime table push")
    }

    fn drop(&mut self, rep: Resource<WamrRuntime>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt)
    }
}

// ---- module ----

impl host::wamr::module::Host for HostState {}

impl host::wamr::module::HostModule for HostState {
    fn from_bytes(
        &mut self,
        runtime: Resource<WamrRuntime>,
        bytes: Vec<u8>,
        name: Option<String>,
    ) -> Result<Resource<WamrModule>, host::wamr::types::Error> {
        let rt = self.table.get(&runtime).map_err(err)?;
        let module = module_from_bytes(rt, &bytes, name.as_deref()).map_err(portable_err)?;
        Ok(self.table.push(module).expect("module table push"))
    }

    fn export_names(&mut self, self_: Resource<WamrModule>) -> Vec<String> {
        // Real FFI walk lives in the `module_export_names` free
        // function; this wrapper just resolves the resource handle.
        match self.table.get(&self_) {
            Ok(m) => module_export_names(m),
            Err(_) => Vec::new(),
        }
    }

    fn import_names(&mut self, self_: Resource<WamrModule>) -> Vec<String> {
        match self.table.get(&self_) {
            Ok(m) => module_import_names(m),
            Err(_) => Vec::new(),
        }
    }

    fn set_wasi_ctx(
        &mut self,
        self_: Resource<WamrModule>,
        ctx: host::wamr::module::WasiCtx,
    ) -> Result<(), host::wamr::types::Error> {
        let portable = WasiCtx {
            args: ctx.args,
            env_vars: ctx.env_vars,
            preopens: ctx.preopens,
        };
        let m = self.table.get_mut(&self_).map_err(err)?;
        module_set_wasi_ctx(m, portable).map_err(portable_err)
    }

    fn drop(&mut self, rep: Resource<WamrModule>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt)
    }
}

// ---- instance + function ----

impl host::wamr::instance::Host for HostState {}

impl host::wamr::instance::HostInstance for HostState {
    fn new(
        &mut self,
        runtime: Resource<WamrRuntime>,
        module: Resource<WamrModule>,
        stack_size: Option<u32>,
    ) -> Resource<WamrInstance> {
        let rt = self.table.get(&runtime).expect("runtime lookup");
        let m = self.table.get(&module).expect("module lookup");
        let inst = instance_new(rt, m, stack_size)
            .unwrap_or_else(|e| panic!("wamr instance_new: {e}"));
        let resource = self.table.push(inst).expect("instance table push");
        self.last_instance_rep = Some(resource.rep());
        resource
    }

    fn find_export(
        &mut self,
        self_: Resource<WamrInstance>,
        name: String,
    ) -> Option<Resource<WamrFunction>> {
        let inst = self.table.get(&self_).ok()?;
        let f = instance_find_export(inst, &name)?;
        self.table.push(f).ok()
    }

    fn drop(&mut self, rep: Resource<WamrInstance>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt)
    }
}

impl host::wamr::instance::HostFunction for HostState {
    fn call(
        &mut self,
        self_: Resource<WamrFunction>,
        args: Vec<host::wamr::types::Value>,
    ) -> Result<Vec<host::wamr::types::Value>, host::wamr::types::Error> {
        // For the call, we need BOTH the function and the instance.
        // The WIT contract passes only the function handle — the
        // adapter's guest-side wrapper stitches them together via
        // its own state. Since our HostState doesn't currently track
        // "which instance did this function come from", we take the
        // most-recently-pushed instance as a heuristic. That's fine
        // for single-instance-at-a-time adapters (adapter-wamr).
        //
        // A future refinement threads the instance handle through the
        // WIT signature or stashes the instance-id on the function
        // resource itself.
        let mapped_args: Vec<WamrValue> = args
            .into_iter()
            .map(|v| match v {
                host::wamr::types::Value::VI32(x) => WamrValue::I32(x),
                host::wamr::types::Value::VI64(x) => WamrValue::I64(x),
                host::wamr::types::Value::VF32(x) => WamrValue::F32(x),
                host::wamr::types::Value::VF64(x) => WamrValue::F64(x),
            })
            .collect();
        // The SDK's `Function::call` takes both a &Function and
        // an &Instance. Our WIT threads only the function. Look up
        // both by rep BEFORE calling — copy the raw SDK values out
        // so we don't hold table borrows across the call.
        //
        // wamr_rust_sdk::Function wraps a `wasm_function_inst_t`
        // (raw pointer). Instance wraps a `wasm_module_inst_t`
        // (raw pointer). Both are Copy; cloning is free.
        let inst_rep = self.last_instance_rep.expect("no instance registered");
        #[cfg(not(feature = "wamr"))]
        {
            let _ = (inst_rep, self_, &mapped_args);
            todo!("skeleton")
        }
        #[cfg(feature = "wamr")]
        {
            let rets = {
                let inst_ref: &WamrInstance = self
                    .table
                    .get(&Resource::<WamrInstance>::new_borrow(inst_rep))
                    .expect("last instance lookup");
                let func_ref: &WamrFunction = self.table.get(&self_).map_err(err)?;
                function_call(func_ref, inst_ref, &mapped_args).map_err(portable_err)?
            };
            // Map back to the WIT-side `types.value` shape — primitives
            // only (the WIT surface predates the extended
            // `Bytes`/`String` WamrValue variants; those are dispatch-
            // callback shapes, not wasm return values). `function_call`
            // above decodes wasm returns from
            // `wasm_func_get_result_types`, which only yields the four
            // wasm 1.0 valkinds — so Bytes/String here would indicate an
            // internal bug. Surface it as an error rather than panic.
            let mut mapped: Vec<host::wamr::types::Value> =
                Vec::with_capacity(rets.len());
            for v in rets {
                let m = match v {
                    WamrValue::I32(x) => host::wamr::types::Value::VI32(x),
                    WamrValue::I64(x) => host::wamr::types::Value::VI64(x),
                    WamrValue::F32(x) => host::wamr::types::Value::VF32(x),
                    WamrValue::F64(x) => host::wamr::types::Value::VF64(x),
                    other @ (WamrValue::Bytes(_) | WamrValue::String(_)) => {
                        return Err(host::wamr::types::Error {
                            message: format!(
                                "HostFunction::call: unexpected {other:?} in wasm \
                                 return values (WIT surface carries primitives only)"
                            ),
                            code: None,
                        });
                    }
                };
                mapped.push(m);
            }
            Ok(mapped)
        }
    }

    fn drop(&mut self, rep: Resource<WamrFunction>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt)
    }
}

// ---- native-symbols ----

impl host::wamr::native_symbols::Host for HostState {
    fn register(
        &mut self,
        runtime: Resource<WamrRuntime>,
        module_name: String,
        function_name: String,
        signature: host::wamr::native_symbols::Signature,
        callback: host::wamr::native_symbols::CallbackId,
    ) -> Result<(), host::wamr::types::Error> {
        // Route through the free function — it stages into the
        // deferred store; the drain happens at module_from_bytes /
        // instance_new. Registrations after the first drain return
        // Err with a specific "must precede module load" message.
        let rt = self.table.get(&runtime).map_err(err)?;
        let sig = NativeSignature {
            params: signature.params.into_iter().map(map_valtype).collect(),
            results: signature.results.into_iter().map(map_valtype).collect(),
        };
        native_symbol_register(rt, &module_name, &function_name, sig, callback)
            .map_err(portable_err)
    }
}

/// Map the bindgen'd `native_symbols::ValType` enum into our portable
/// `ValType`. Kept out of the impl body so the enum layout stays local
/// to the mapping code.
fn map_valtype(v: host::wamr::native_symbols::ValType) -> ValType {
    use host::wamr::native_symbols::ValType as B;
    match v {
        B::I32 => ValType::I32,
        B::I64 => ValType::I64,
        B::F32 => ValType::F32,
        B::F64 => ValType::F64,
    }
}

// ---- wasi ----

impl host::wamr::wasi::Host for HostState {}

// ---- aot ----

impl host::wamr::aot::Host for HostState {
    fn is_aot(&mut self, bytes: Vec<u8>) -> bool {
        is_aot(&bytes)
    }
}
// wasmos:runtime/types is a pure-type interface — no functions to
// serve. bindgen still emits a marker `Host` trait; implement it so
// the bindgen'd add_to_linker plumbing accepts the state type.
impl wasmos::runtime::types::Host for HostState {}

// tegmentum:common/errors is pulled in transitively via
// wasmos:runtime/types — same marker-only story.
impl tegmentum::common::errors::Host for HostState {}

// ---- helpers ----

fn err(_: wasmtime::component::ResourceTableError) -> host::wamr::types::Error {
    host::wamr::types::Error {
        message: "resource lookup failed".into(),
        code: None,
    }
}

pub(crate) fn wt(_: wasmtime::component::ResourceTableError) -> wasmtime::Error {
    wasmtime::Error::msg("resource drop failed")
}

fn portable_err(e: WamrError) -> host::wamr::types::Error {
    host::wamr::types::Error {
        message: e.message,
        code: e.code,
    }
}

/// Register every host:wamr interface on a wasmtime component linker.
/// Companion to `wasmos_runtime::internal::add_to_linker` — call from a
/// native embedder to serve adapter-wamr.wasm's `host:wamr` imports.
///
/// Also registers the ADR-0004 Layer-1 uniform host primitives
/// (`wasmos:host/timers` + `wasmos:host/http`) unconditionally.
/// adapter-wasm-cm's Layer-2 impls, or any perf-native adapter that
/// consumes the same primitives, always resolve them without checking
/// grants first — capability semantics live in the wasm adapter
/// above; the host owes the raw primitive.
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut wasmtime::component::Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> anyhow::Result<()> {
    host::wamr::types::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::runtime::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::module::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::instance::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::native_symbols::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::wasi::add_to_linker::<T, HostData>(linker, getter)?;
    host::wamr::aot::add_to_linker::<T, HostData>(linker, getter)?;
    // ADR 0004 Layer-1 uniform host primitives.
    wasmos::host::timers::add_to_linker::<T, HostData>(linker, getter)?;
    wasmos::host::http::add_to_linker::<T, HostData>(linker, getter)?;
    // ADR 0007 Layer-1 uniform WebSocket primitive.
    wasmos::host::websocket::add_to_linker::<T, HostData>(linker, getter)?;
    Ok(())
}
