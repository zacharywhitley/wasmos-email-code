//! ADR-0029 D2 follow-up (2026-09-01) — typed-args + sync
//! dispatch path on CoreImports.
//!
//! Closes the largest remaining wasmos-side perf gap from
//! Session 8's `wasmos_overhead` bench. See
//! `CoreImports::register_typed` for the full rationale.

use std::sync::Arc;

use wasmos_runtime_api::{
    CoreImportContext, CoreImportCtxImpl, CoreImports, CoreValue, RuntimeError,
    RuntimeResult, TypedCoreArgs, TypedCoreRet,
};

/// Stub ctx that never populates guest memory — the tests here
/// exercise the dispatch path shape, not guest-memory access.
struct StubCtx;
impl CoreImportCtxImpl for StubCtx {
    fn guest_memory_read(
        &mut self,
        _name: &str,
        _offset: u64,
        _dest: &mut [u8],
    ) -> RuntimeResult<()> {
        Err(RuntimeError::msg("no guest memory in stub ctx"))
    }
    fn guest_memory_write(
        &mut self,
        _name: &str,
        _offset: u64,
        _src: &[u8],
    ) -> RuntimeResult<()> {
        Err(RuntimeError::msg("no guest memory in stub ctx"))
    }
    fn guest_memory_size(&mut self, _name: &str) -> RuntimeResult<u64> {
        Err(RuntimeError::msg("no guest memory in stub ctx"))
    }
    fn guest_memory_grow(
        &mut self,
        _name: &str,
        _delta: u64,
    ) -> RuntimeResult<u64> {
        Err(RuntimeError::msg("no guest memory in stub ctx"))
    }
    fn with_guest_memory(
        &mut self,
        _name: &str,
        _offset: u64,
        _len: u64,
        _f: &mut dyn FnMut(&[u8]) -> RuntimeResult<()>,
    ) -> RuntimeResult<()> {
        Err(RuntimeError::msg("no guest memory in stub ctx"))
    }
    fn with_guest_memory_mut(
        &mut self,
        _name: &str,
        _offset: u64,
        _len: u64,
        _f: &mut dyn FnMut(&mut [u8]) -> RuntimeResult<()>,
    ) -> RuntimeResult<()> {
        Err(RuntimeError::msg("no guest memory in stub ctx"))
    }
}

// ── Scalar arg / return ─────────────────────────────────────────

#[test]
fn scalar_i32_arg_and_return_lifts_lowers_via_core_value_i32() {
    let vals = vec![CoreValue::I32(42)];
    let n: i32 = TypedCoreArgs::from_core_values(vals).expect("lift");
    assert_eq!(n, 42);
    let out = (n * 2).to_core_values();
    assert_eq!(out, vec![CoreValue::I32(84)]);
}

#[test]
fn scalar_i64_arg_and_return() {
    let vals = vec![CoreValue::I64(0x1234_5678_9abc)];
    let n: i64 = TypedCoreArgs::from_core_values(vals).expect("lift");
    assert_eq!(n, 0x1234_5678_9abc);
    let out = n.to_core_values();
    assert_eq!(out, vec![CoreValue::I64(0x1234_5678_9abc)]);
}

#[test]
fn unit_arg_lifts_from_empty_vec_and_lowers_to_empty_vec() {
    let vals: Vec<CoreValue> = vec![];
    let _: () = TypedCoreArgs::from_core_values(vals).expect("lift ()");
    let out = ().to_core_values();
    assert!(out.is_empty());
}

// ── Tuple args ─────────────────────────────────────────────────

#[test]
fn tuple_i32_i32_arg_lifts_from_two_i32_values() {
    let vals = vec![CoreValue::I32(3), CoreValue::I32(4)];
    let (a, b): (i32, i32) =
        TypedCoreArgs::from_core_values(vals).expect("lift (i32, i32)");
    assert_eq!((a, b), (3, 4));
}

#[test]
fn tuple_i64_i32_arg_mixed_scalars() {
    let vals = vec![CoreValue::I64(0xdead), CoreValue::I32(0xbeef)];
    let (a, b): (i64, i32) =
        TypedCoreArgs::from_core_values(vals).expect("lift (i64, i32)");
    assert_eq!(a, 0xdead);
    assert_eq!(b, 0xbeef);
}

#[test]
fn tuple_i32_i32_i32_i32_i32_arity_5() {
    let vals: Vec<CoreValue> = (0..5).map(CoreValue::I32).collect();
    let (a, b, c, d, e): (i32, i32, i32, i32, i32) =
        TypedCoreArgs::from_core_values(vals).expect("lift arity 5");
    assert_eq!((a, b, c, d, e), (0, 1, 2, 3, 4));
}

// ── Wrong-shape errors ────────────────────────────────────────

#[test]
fn wrong_arity_errors_with_shape_diagnostic() {
    // Handler declared (i32, i32) — vec has 3.
    let vals = vec![CoreValue::I32(1), CoreValue::I32(2), CoreValue::I32(3)];
    let e = <(i32, i32) as TypedCoreArgs>::from_core_values(vals).unwrap_err();
    assert!(e.to_string().contains("expected 2 values, got 3"), "err: {e}");
}

#[test]
fn wrong_variant_errors_with_expected_variant_named() {
    // Handler declared i32 — vec has an i64.
    let vals = vec![CoreValue::I64(0)];
    let e = <i32 as TypedCoreArgs>::from_core_values(vals).unwrap_err();
    assert!(e.to_string().contains("expected [CoreValue::I32]"), "err: {e}");
}

// ── End-to-end: register_typed + dispatch through TypedCoreImport ──

#[test]
fn register_typed_dispatches_through_typed_core_import() {
    // A handler shaped like tvm-wasm's `raw_linker.rs::TvmAlloc` —
    // (i32, i32) region+size, returns i64 packed handle.
    let imports = CoreImports::new().register_typed(
        "tvm",
        "alloc",
        |_ctx: &mut CoreImportContext<'_>, (region, size): (i32, i32)| -> RuntimeResult<i64> {
            Ok(((region as i64) << 32) | (size as i64))
        },
    );

    // Adapter-side dispatch: fetch the TypedCoreImport, call it
    // with the raw args the wasm engine would have produced.
    let entry = imports.get_typed("tvm", "alloc").expect("registered");
    let mut inner = StubCtx;
    let mut ctx = CoreImportContext::new(&mut inner);
    let out = entry
        .call(&mut ctx, vec![CoreValue::I32(5), CoreValue::I32(64)])
        .expect("dispatch");
    // ((5 << 32) | 64) = 0x0000_0005_0000_0040
    assert_eq!(out, vec![CoreValue::I64(0x0000_0005_0000_0040)]);
}

#[test]
fn register_typed_unit_return_dispatches_to_empty_vec() {
    let imports = CoreImports::new().register_typed(
        "env",
        "noop",
        |_ctx: &mut CoreImportContext<'_>, _: ()| -> RuntimeResult<()> { Ok(()) },
    );
    let entry = imports.get_typed("env", "noop").expect("registered");
    let mut inner = StubCtx;
    let mut ctx = CoreImportContext::new(&mut inner);
    let out = entry.call(&mut ctx, vec![]).expect("dispatch");
    assert!(out.is_empty());
}

#[test]
fn is_empty_and_len_account_for_typed_registrations() {
    let empty = CoreImports::new();
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);

    let one = CoreImports::new().register_typed(
        "env",
        "noop",
        |_ctx: &mut CoreImportContext<'_>, _: ()| -> RuntimeResult<()> { Ok(()) },
    );
    assert!(!one.is_empty());
    assert_eq!(one.len(), 1);

    // Duplicated (module, name) across paths — counts twice
    // (once per path).
    struct DynFn;
    #[async_trait::async_trait]
    impl wasmos_runtime_api::CoreImportFn for DynFn {
        async fn call(
            &self,
            _ctx: &mut CoreImportContext<'_>,
            _args: Vec<CoreValue>,
        ) -> RuntimeResult<Vec<CoreValue>> {
            Ok(vec![])
        }
    }
    let both = one
        .clone()
        .register("env", "noop", Arc::new(DynFn) as Arc<dyn wasmos_runtime_api::CoreImportFn>);
    assert_eq!(both.len(), 2);
}
