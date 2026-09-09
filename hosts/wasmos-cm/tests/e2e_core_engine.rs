//! Phase 6.8.b Session 3 — end-to-end integration tests for the
//! `wasmcm:host/core-engine` port.
//!
//! Same shape as `e2e.rs` (the component-runtime tests): registers
//! a `FakeCoreHost`, dispatches through the wasmos public API path
//! (`HostImports.get`, `HostCall::call`), asserts wire shapes +
//! rep round-trips.
//!
//! Coverage is representative rather than exhaustive across all 32
//! methods — the shape guarantee comes from the wasmos-side
//! `#[host_iface]` classifier tests. This file exercises one
//! method per interesting shape:
//!   * capability query (0 args, WitRecord return)
//!   * compile (Vec<u8> → Resource<Module>)
//!   * module-imports (Resource → Vec<ImportDescriptor> — nested
//!     WitRecord w/ nested WitVariant)
//!   * instance-export-func (→ Option<Resource<Function>>)
//!   * call (Vec<CoreValue> both directions — WitVariant round-trip)
//!   * memory-read + memory-read-u32 (typed shapes)
//!   * global-get (WitVariant return, no Result wrap)
//!   * unknown-method error surface

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use wasmos_runtime_api::{
    Bytes, HostCallContext, HostCallCtxImpl, HostImports, Resource, RuntimeError, RuntimeResult,
    Value,
};

use wasmcm_cmhost_wasmos::{
    add_core_engine_to_wasmos_imports, CoreEngineHost, CoreInstance, CoreValType, CoreValue,
    EngineCapabilities, ExportDescriptor, ExternImport, ExternalType, FuncType, Function, Global,
    GlobalType, GuestDispatch, ImportDescriptor, Memory, MemoryType, Module, Table, TableType,
    WasmcmError, CORE_ENGINE_IFACE,
};

// ── Ctx stub (real reps + handles) ────────────────────────────

#[derive(Default)]
struct StubCtxState {
    reps: HashMap<(u64, u64), u32>,
    next_handle: u64,
}

#[derive(Clone, Default)]
struct SharedStubCtxState {
    inner: Arc<Mutex<StubCtxState>>,
}

struct StubCtx {
    shared: SharedStubCtxState,
}

impl HostCallCtxImpl for StubCtx {
    fn new_host_resource(
        &mut self,
        _interface: &str,
        _resource_name: &str,
        rep: u32,
    ) -> RuntimeResult<Value> {
        let mut s = self.shared.inner.lock().unwrap();
        let handle_id = s.next_handle;
        s.next_handle += 1;
        s.reps.insert((0xC0DEu64, handle_id), rep);
        Ok(Value::Resource {
            store_id: 0xC0DEu64,
            handle_id,
        })
    }
    fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
        let Value::Resource {
            store_id,
            handle_id,
        } = value
        else {
            return Err(RuntimeError::msg(format!(
                "stub resource_rep: expected Value::Resource, got {value:?}"
            )));
        };
        let s = self.shared.inner.lock().unwrap();
        s.reps
            .get(&(*store_id, *handle_id))
            .copied()
            .ok_or_else(|| RuntimeError::msg(format!("no rep for ({store_id}, {handle_id})")))
    }
}

fn shared_state() -> SharedStubCtxState {
    SharedStubCtxState::default()
}
fn ctx_of(s: &SharedStubCtxState) -> HostCallContext<'static> {
    let boxed: &'static mut StubCtx = Box::leak(Box::new(StubCtx { shared: s.clone() }));
    HostCallContext::new(boxed)
}

// ── FakeCoreHost — enough state to exercise round-trips ──────

#[derive(Default)]
struct FakeState {
    modules: HashMap<u32, Vec<u8>>,
    memory_bytes: HashMap<u32, Vec<u8>>,
    /// Reps mapping instance → per-name Function rep. Populated
    /// on-demand from `instance_export_func` calls that succeed.
    instance_funcs: HashMap<(u32, String), u32>,
    next_rep: u32,
}

struct FakeCoreHost {
    state: Mutex<FakeState>,
}

impl FakeCoreHost {
    fn new() -> Self {
        Self {
            state: Mutex::new(FakeState {
                next_rep: 1000,
                ..Default::default()
            }),
        }
    }
    fn alloc(&self) -> u32 {
        let mut s = self.state.lock().unwrap();
        let r = s.next_rep;
        s.next_rep += 1;
        r
    }
}

#[async_trait]
impl CoreEngineHost for FakeCoreHost {
    async fn guest_dispatch_new(
        &self,
        dispatcher_instance: Resource<CoreInstance>,
        export_name: String,
    ) -> Result<Resource<GuestDispatch>, WasmcmError> {
        // Simple stub: allocate a rep, no state tracking — the test
        // asserts the constructor dispatches correctly, not the
        // dispatcher-frame runtime behavior.
        if export_name.is_empty() {
            return Err(WasmcmError::Invalid("empty export name".into()));
        }
        let _ = dispatcher_instance.handle(); // silence unused
        Ok(Resource::<GuestDispatch>::from_raw(self.alloc(), true))
    }

    async fn query_engine_capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            multi_value: true,
            reference_types: true,
            bulk_memory: true,
            multi_memory: false,
            memory64: false,
            function_references: false,
            gc: false,
            exceptions: false,
            threads: true,
            simd: true,
            tail_call: false,
        }
    }

    async fn compile(&self, bytes: Vec<u8>) -> Result<Resource<Module>, WasmcmError> {
        if bytes.is_empty() {
            return Err(WasmcmError::Malformed("empty bytes".into()));
        }
        let rep = self.alloc();
        self.state.lock().unwrap().modules.insert(rep, bytes);
        Ok(Resource::<Module>::from_raw(rep, true))
    }

    async fn module_imports(&self, module: Resource<Module>) -> Vec<ImportDescriptor> {
        // Session 3d — ImportDescriptor is now the real Rust tuple
        // `(ImportKey, ExternalType)`. Constructed via `(k, v)`.
        vec![(
            wasmcm_cmhost_wasmos::ImportKey {
                module: format!("env-{}", module.handle()),
                name: "sum".into(),
            },
            ExternalType::Function(FuncType {
                params: vec![CoreValType::I32, CoreValType::I32],
                results: vec![CoreValType::I32],
            }),
        )]
    }

    async fn module_exports(&self, _module: Resource<Module>) -> Vec<ExportDescriptor> {
        vec![]
    }

    async fn instantiate(
        &self,
        module: Resource<Module>,
        _imports: Vec<ExternImport>,
    ) -> Result<Resource<CoreInstance>, WasmcmError> {
        let mrep = module.handle();
        let s = self.state.lock().unwrap();
        if !s.modules.contains_key(&mrep) {
            return Err(WasmcmError::InvalidHandle);
        }
        drop(s);
        let inst_rep = self.alloc();
        Ok(Resource::<CoreInstance>::from_raw(inst_rep, true))
    }

    async fn instance_export_func(
        &self,
        instance: Resource<CoreInstance>,
        name: String,
    ) -> Result<Option<Resource<Function>>, WasmcmError> {
        // Return Some for one specific name to exercise both arms.
        if name == "run" {
            let rep = self.alloc();
            self.state
                .lock()
                .unwrap()
                .instance_funcs
                .insert((instance.handle(), name), rep);
            Ok(Some(Resource::<Function>::from_raw(rep, true)))
        } else {
            Ok(None)
        }
    }

    async fn instance_export_memory(
        &self,
        _instance: Resource<CoreInstance>,
        name: String,
    ) -> Result<Option<Resource<Memory>>, WasmcmError> {
        if name == "memory" {
            let rep = self.alloc();
            self.state
                .lock()
                .unwrap()
                .memory_bytes
                .insert(rep, vec![0u8; 64]);
            Ok(Some(Resource::<Memory>::from_raw(rep, true)))
        } else {
            Ok(None)
        }
    }

    async fn instance_export_table(
        &self,
        _instance: Resource<CoreInstance>,
        _name: String,
    ) -> Result<Option<Resource<Table>>, WasmcmError> {
        Ok(None)
    }

    async fn instance_export_global(
        &self,
        _instance: Resource<CoreInstance>,
        _name: String,
    ) -> Result<Option<Resource<Global>>, WasmcmError> {
        Ok(None)
    }

    async fn func_type_of(&self, _f: Resource<Function>) -> FuncType {
        FuncType {
            params: vec![],
            results: vec![],
        }
    }

    async fn call(
        &self,
        _f: Resource<Function>,
        args: Vec<CoreValue>,
    ) -> Result<Vec<CoreValue>, WasmcmError> {
        // Echo args back so round-trip is visible.
        Ok(args)
    }

    async fn memory_type_of(&self, _m: Resource<Memory>) -> MemoryType {
        MemoryType {
            min_pages: 1,
            max_pages: None,
            shared: false,
            is64: false,
        }
    }

    async fn memory_size_pages(&self, _m: Resource<Memory>) -> u64 {
        1
    }

    async fn memory_grow(&self, _m: Resource<Memory>, _delta: u64) -> Result<u64, WasmcmError> {
        Ok(1)
    }

    async fn memory_read(
        &self,
        m: Resource<Memory>,
        offset: u64,
        length: u64,
    ) -> Result<Vec<u8>, WasmcmError> {
        let s = self.state.lock().unwrap();
        let bytes = s
            .memory_bytes
            .get(&m.handle())
            .ok_or(WasmcmError::InvalidHandle)?;
        let start = offset as usize;
        let end = start + length as usize;
        if end > bytes.len() {
            return Err(WasmcmError::Trap("mem oob".into()));
        }
        Ok(bytes[start..end].to_vec())
    }

    async fn memory_write(
        &self,
        m: Resource<Memory>,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<(), WasmcmError> {
        let mut s = self.state.lock().unwrap();
        let buf = s
            .memory_bytes
            .get_mut(&m.handle())
            .ok_or(WasmcmError::InvalidHandle)?;
        let start = offset as usize;
        if start + bytes.len() > buf.len() {
            return Err(WasmcmError::Trap("mem oob".into()));
        }
        buf[start..start + bytes.len()].copy_from_slice(&bytes);
        Ok(())
    }

    // Typed loads / stores — minimal impls sufficient for the
    // "surface is wired end-to-end" tests.
    async fn memory_read_u8(&self, m: Resource<Memory>, o: u64) -> Result<u8, WasmcmError> {
        let bs = self.memory_read(m, o, 1).await?;
        Ok(bs[0])
    }
    async fn memory_read_u16(&self, m: Resource<Memory>, o: u64) -> Result<u16, WasmcmError> {
        let bs = self.memory_read(m, o, 2).await?;
        Ok(u16::from_le_bytes([bs[0], bs[1]]))
    }
    async fn memory_read_u32(&self, m: Resource<Memory>, o: u64) -> Result<u32, WasmcmError> {
        let bs = self.memory_read(m, o, 4).await?;
        Ok(u32::from_le_bytes([bs[0], bs[1], bs[2], bs[3]]))
    }
    async fn memory_read_u64(&self, m: Resource<Memory>, o: u64) -> Result<u64, WasmcmError> {
        let bs = self.memory_read(m, o, 8).await?;
        Ok(u64::from_le_bytes([
            bs[0], bs[1], bs[2], bs[3], bs[4], bs[5], bs[6], bs[7],
        ]))
    }
    async fn memory_read_f32(&self, m: Resource<Memory>, o: u64) -> Result<f32, WasmcmError> {
        Ok(f32::from_bits(self.memory_read_u32(m, o).await?))
    }
    async fn memory_read_f64(&self, m: Resource<Memory>, o: u64) -> Result<f64, WasmcmError> {
        Ok(f64::from_bits(self.memory_read_u64(m, o).await?))
    }
    async fn memory_write_u8(&self, m: Resource<Memory>, o: u64, v: u8) -> Result<(), WasmcmError> {
        self.memory_write(m, o, vec![v]).await
    }
    async fn memory_write_u16(
        &self,
        m: Resource<Memory>,
        o: u64,
        v: u16,
    ) -> Result<(), WasmcmError> {
        self.memory_write(m, o, v.to_le_bytes().to_vec()).await
    }
    async fn memory_write_u32(
        &self,
        m: Resource<Memory>,
        o: u64,
        v: u32,
    ) -> Result<(), WasmcmError> {
        self.memory_write(m, o, v.to_le_bytes().to_vec()).await
    }
    async fn memory_write_u64(
        &self,
        m: Resource<Memory>,
        o: u64,
        v: u64,
    ) -> Result<(), WasmcmError> {
        self.memory_write(m, o, v.to_le_bytes().to_vec()).await
    }
    async fn memory_write_f32(
        &self,
        m: Resource<Memory>,
        o: u64,
        v: f32,
    ) -> Result<(), WasmcmError> {
        self.memory_write_u32(m, o, v.to_bits()).await
    }
    async fn memory_write_f64(
        &self,
        m: Resource<Memory>,
        o: u64,
        v: f64,
    ) -> Result<(), WasmcmError> {
        self.memory_write_u64(m, o, v.to_bits()).await
    }

    async fn table_type_of(&self, _t: Resource<Table>) -> TableType {
        TableType {
            element: CoreValType::Funcref,
            min: 0,
            max: None,
        }
    }
    async fn table_size(&self, _t: Resource<Table>) -> u32 {
        0
    }
    async fn table_grow(
        &self,
        _t: Resource<Table>,
        _d: u32,
        _init: CoreValue,
    ) -> Result<u32, WasmcmError> {
        Ok(0)
    }
    async fn table_get(&self, _t: Resource<Table>, _i: u32) -> Result<CoreValue, WasmcmError> {
        Ok(CoreValue::Funcref(None))
    }
    async fn table_set(
        &self,
        _t: Resource<Table>,
        _i: u32,
        _v: CoreValue,
    ) -> Result<(), WasmcmError> {
        Ok(())
    }

    async fn global_type_of(&self, _g: Resource<Global>) -> GlobalType {
        GlobalType {
            content: CoreValType::I32,
            mutable: true,
        }
    }
    async fn global_get(&self, _g: Resource<Global>) -> CoreValue {
        CoreValue::I32(42)
    }
    async fn global_set(&self, _g: Resource<Global>, _v: CoreValue) -> Result<(), WasmcmError> {
        Ok(())
    }
}

// ── Tests ─────────────────────────────────────────────────────

fn setup() -> (SharedStubCtxState, Arc<dyn wasmos_runtime_api::HostCall>) {
    let shared = shared_state();
    let mut imports = HostImports::new();
    add_core_engine_to_wasmos_imports(&mut imports, Arc::new(FakeCoreHost::new()));
    let handler = imports.get(CORE_ENGINE_IFACE).unwrap().clone();
    (shared, handler)
}

#[tokio::test]
async fn query_engine_capabilities_returns_wit_record() {
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    let out = handler
        .call(&mut ctx, "query-engine-capabilities", vec![])
        .await
        .expect("call");
    // Should return a single Value::Record.
    assert_eq!(out.len(), 1);
    assert!(matches!(out[0], Value::Record(_)));
}

#[tokio::test]
async fn compile_returns_resource_module() {
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    let out = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![0u8, 1, 2]))],
        )
        .await
        .expect("compile");
    match &out[0] {
        Value::Resource {
            store_id,
            handle_id,
        } => {
            let rep = shared.inner.lock().unwrap().reps[&(*store_id, *handle_id)];
            assert_eq!(rep, 1000, "first FakeCoreHost alloc == 1000");
        }
        other => panic!("expected Resource, got {other:?}"),
    }
}

#[tokio::test]
async fn module_imports_returns_vec_of_import_descriptor() {
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    let m = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![1u8]))],
        )
        .await
        .expect("compile")
        .remove(0);
    let out = handler
        .call(&mut ctx, "module-imports", vec![m])
        .await
        .expect("module-imports");
    // Session 3d — ImportDescriptor is a real Rust tuple, so its
    // wire shape is Value::Tuple(Value::Record for ImportKey,
    // Value::Variant for ExternalType), not Value::Record like
    // before. This test now proves the tuple wire shape.
    match &out[0] {
        Value::List(items) => {
            assert_eq!(items.len(), 1);
            match &items[0] {
                Value::Tuple(pair) => {
                    assert_eq!(pair.len(), 2);
                    assert!(matches!(pair[0], Value::Record(_))); // ImportKey
                    assert!(matches!(pair[1], Value::Variant { .. })); // ExternalType
                }
                other => panic!("expected Tuple(ImportKey, ExternalType), got {other:?}"),
            }
        }
        o => panic!("expected List, got {o:?}"),
    }
}

#[tokio::test]
async fn instance_export_func_some_returns_option_resource_some() {
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    let m = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![1u8]))],
        )
        .await
        .expect("compile")
        .remove(0);
    let inst = handler
        .call(&mut ctx, "instantiate", vec![m, Value::List(vec![])])
        .await
        .expect("instantiate")
        .remove(0);
    let out = handler
        .call(
            &mut ctx,
            "instance-export-func",
            vec![inst, Value::String("run".into())],
        )
        .await
        .expect("instance-export-func");
    match &out[0] {
        Value::Option(Some(boxed)) => match boxed.as_ref() {
            Value::Resource { .. } => {}
            o => panic!("expected inner Resource, got {o:?}"),
        },
        o => panic!("expected Option(Some), got {o:?}"),
    }
}

#[tokio::test]
async fn instance_export_func_none_returns_option_none() {
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    let m = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![1u8]))],
        )
        .await
        .expect("compile")
        .remove(0);
    let inst = handler
        .call(&mut ctx, "instantiate", vec![m, Value::List(vec![])])
        .await
        .expect("instantiate")
        .remove(0);
    let out = handler
        .call(
            &mut ctx,
            "instance-export-func",
            vec![inst, Value::String("nope".into())],
        )
        .await
        .expect("instance-export-func");
    assert_eq!(out, vec![Value::Option(None)]);
}

#[tokio::test]
async fn call_round_trips_core_value_list_via_wit_variant() {
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    let m = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![1u8]))],
        )
        .await
        .expect("compile")
        .remove(0);
    let inst = handler
        .call(&mut ctx, "instantiate", vec![m, Value::List(vec![])])
        .await
        .expect("instantiate")
        .remove(0);
    let f = handler
        .call(
            &mut ctx,
            "instance-export-func",
            vec![inst, Value::String("run".into())],
        )
        .await
        .expect("export-func");
    let f_res = match f.into_iter().next().unwrap() {
        Value::Option(Some(boxed)) => *boxed,
        o => panic!("{o:?}"),
    };
    // Build a Vec<CoreValue> arg via WitBridgeCtx (Session 3c —
    // CoreValue is now #[wit_ctx]-only). The classifier's
    // Vec<T: WitBridgeCtx> arg codepath handles the outer marshal;
    // this test constructs the wire List directly using
    // WitBridgeCtx to prove the same shape round-trips.
    //
    // Externref (Option<u64>) replaces the pre-3c Funcref u32
    // proxy for this test — Funcref is now
    // Option<Resource<Function>> which would need the ctx to
    // pre-mint a matching handle; that shape is exercised in
    // wit_ctx_shapes.rs::core_value_funcref_some_marshals_via_ctx.
    use wasmos_runtime_api::WitBridgeCtx;
    let arg = Value::List(vec![
        CoreValue::I32(-7).to_value_ctx(&mut ctx).unwrap(),
        CoreValue::F64(2.5).to_value_ctx(&mut ctx).unwrap(),
        CoreValue::Externref(Some(123))
            .to_value_ctx(&mut ctx)
            .unwrap(),
    ]);
    let out = handler
        .call(&mut ctx, "call", vec![f_res, arg])
        .await
        .expect("call");
    // Return is a single Value::List of the same three CoreValue shapes.
    match &out[0] {
        Value::List(items) => {
            assert_eq!(items.len(), 3);
            let decoded: Vec<_> = items
                .iter()
                .cloned()
                .map(|v| CoreValue::from_value_ctx(v, &mut ctx).expect("decode"))
                .collect();
            assert_eq!(
                decoded,
                vec![
                    CoreValue::I32(-7),
                    CoreValue::F64(2.5),
                    CoreValue::Externref(Some(123)),
                ]
            );
        }
        o => panic!("expected List, got {o:?}"),
    }
}

#[tokio::test]
async fn memory_read_and_typed_read_u32_round_trip() {
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    // Set up an instance + get its memory.
    let m = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![1u8]))],
        )
        .await
        .expect("compile")
        .remove(0);
    let inst = handler
        .call(&mut ctx, "instantiate", vec![m, Value::List(vec![])])
        .await
        .expect("instantiate")
        .remove(0);
    let mem_v = handler
        .call(
            &mut ctx,
            "instance-export-memory",
            vec![inst, Value::String("memory".into())],
        )
        .await
        .expect("export-memory")
        .remove(0);
    let mem = match mem_v {
        Value::Option(Some(b)) => *b,
        o => panic!("{o:?}"),
    };

    // Write 4 bytes at offset 8: 0xDEADBEEF little-endian.
    handler
        .call(
            &mut ctx,
            "memory-write",
            vec![
                mem.clone(),
                Value::U64(8),
                Value::Bytes(Bytes::from(vec![0xEFu8, 0xBE, 0xAD, 0xDE])),
            ],
        )
        .await
        .expect("write");
    // Bulk read them back.
    let out = handler
        .call(
            &mut ctx,
            "memory-read",
            vec![mem.clone(), Value::U64(8), Value::U64(4)],
        )
        .await
        .expect("read");
    assert_eq!(
        out,
        vec![Value::Bytes(Bytes::from(vec![0xEFu8, 0xBE, 0xAD, 0xDE]))]
    );
    // Typed read u32 → 0xDEADBEEF.
    let out = handler
        .call(&mut ctx, "memory-read-u32", vec![mem, Value::U64(8)])
        .await
        .expect("read-u32");
    assert_eq!(out, vec![Value::U32(0xDEADBEEF)]);
}

#[tokio::test]
async fn global_get_returns_wit_variant_core_value() {
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    // Directly synthesize a Value::Resource for a Global (FakeHost
    // doesn't check; global_get is a no-arg-taking stub).
    let global_v = ctx_of(&shared)
        .new_typed_resource::<Global>(0)
        .expect("new_typed_resource");
    let out = handler
        .call(&mut ctx, "global-get", vec![global_v])
        .await
        .expect("global-get");
    // Should decode back to CoreValue::I32(42). Session 3c —
    // CoreValue is #[wit_ctx]-only.
    use wasmos_runtime_api::WitBridgeCtx;
    let cv = CoreValue::from_value_ctx(out.into_iter().next().unwrap(), &mut ctx).expect("decode");
    assert_eq!(cv, CoreValue::I32(42));
}

#[tokio::test]
async fn guest_dispatch_constructor_dispatches_via_wit_shape() {
    // The trait method `guest_dispatch_new` is wired to the wit-
    // bindgen-style `[constructor]guest-dispatch` name via
    // #[method(...)] override. This test proves that name lands
    // through HostCall::call dispatch (auto-kebab would produce
    // `guest-dispatch-new`, which is what a bindgen!-hosted
    // interface would NOT recognise).
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    let m = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![1u8]))],
        )
        .await
        .expect("compile")
        .remove(0);
    let inst = handler
        .call(&mut ctx, "instantiate", vec![m, Value::List(vec![])])
        .await
        .expect("instantiate")
        .remove(0);
    let out = handler
        .call(
            &mut ctx,
            "[constructor]guest-dispatch",
            vec![inst, Value::String("cm-dispatch".into())],
        )
        .await
        .expect("constructor");
    match &out[0] {
        Value::Resource { .. } => {}
        o => panic!("expected Resource<GuestDispatch>, got {o:?}"),
    }
}

#[tokio::test]
async fn guest_dispatch_constructor_error_bridges() {
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    let m = handler
        .call(
            &mut ctx,
            "compile",
            vec![Value::Bytes(Bytes::from(vec![1u8]))],
        )
        .await
        .expect("compile")
        .remove(0);
    let inst = handler
        .call(&mut ctx, "instantiate", vec![m, Value::List(vec![])])
        .await
        .expect("instantiate")
        .remove(0);
    // Empty export-name → WasmcmError::Invalid → bridges through
    // the RuntimeError::msg wrap with the iface tag.
    let err = handler
        .call(
            &mut ctx,
            "[constructor]guest-dispatch",
            vec![inst, Value::String(String::new())],
        )
        .await
        .expect_err("empty export name");
    let msg = err.to_string();
    assert!(msg.contains("invalid"), "err: {msg}");
    assert!(msg.contains("empty export name"), "err: {msg}");
}

#[tokio::test]
async fn unknown_method_errors_cleanly() {
    let (shared, handler) = setup();
    let mut ctx = ctx_of(&shared);
    let err = handler
        .call(&mut ctx, "does-not-exist", vec![])
        .await
        .expect_err("unknown");
    assert!(err.to_string().contains("does-not-exist"));
}
