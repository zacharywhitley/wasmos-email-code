//! Phase 6.13 Session 4 — end-to-end test for the real
//! `CoreImportContext` on the WAMR SDK backend.
//!
//! Mirrors the v48 `core_import_ctx` test-suite shape (see
//! `runtime/wasmtime/v48/tests/core_import_ctx.rs`) but runs
//! against WAMR. Proves the TLS-based `CurrentInstanceGuard` +
//! wamrx's safe `Instance::get_memory` path lets host imports
//! read/write guest-exported memory the same way as on the
//! wasmtime adapters.
//!
//! # Why one test function
//!
//! WAMR's `wasm_runtime_full_init` is a process-global operation
//! (wamr-rust-sdk docs the "one runtime per process" pattern
//! explicitly; wamrx exposes the same underlying limitation).
//! Multiple `WamrRuntime::new()` calls running in parallel across
//! separate `#[tokio::test]` fns from the SAME test binary
//! segfault on WAMR-internal shared state. The existing lib.rs
//! wamr-sdk tests dodge this by testing narrow slices (compile,
//! simple call, etc.); tests that both register host fns AND
//! run call_function are more sensitive.
//!
//! Consolidating three assertions into ONE test fn keeps the
//! WamrRuntime creation serial within the test binary while
//! staying idiomatic — a serial_test dep would be another
//! reasonable choice.
//!
//! Gated on the `wamr-sdk` feature — the Session-1 skeleton
//! build has no runtime to test against.

#![cfg(feature = "wamr-sdk")]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use wasmos_runtime_api::Bytes;
use wasmos_runtime_api::{
    CompileOptions, ComponentSource, CoreImportContext, CoreImportFn, CoreImports, CoreValue,
    ExecutionContext, Runtime, RuntimeError, RuntimeResult,
};
use wasmos_runtime_wamr::WamrRuntime;

/// Standard write_at/read_at test guest — matches the v48
/// counterpart. Imports must precede memory + funcs per wasm
/// spec.
const GUEST_WAT: &str = r#"
    (module
      (import "env" "write_at" (func $write_at (param i32 i32 i32)))
      (import "env" "read_at" (func $read_at (param i32 i32) (result i32)))
      (memory (export "memory") 1)
      (func (export "run") (result i32)
        i32.const 0
        i32.const 0xDEADBEEF
        i32.const 4
        call $write_at
        i32.const 0
        i32.const 4
        call $read_at))
"#;

/// Handler that packs `value` as `len` little-endian bytes and
/// writes into guest memory `"memory"` at `offset`.
struct WriteAt;

#[async_trait]
impl CoreImportFn for WriteAt {
    async fn call(
        &self,
        ctx: &mut CoreImportContext<'_>,
        args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        let (offset, value, len) = match args.as_slice() {
            [CoreValue::I32(o), CoreValue::I32(v), CoreValue::I32(l)] => (*o, *v, *l),
            other => {
                return Err(RuntimeError::msg(format!(
                    "write_at: expected [I32, I32, I32], got {other:?}"
                )));
            }
        };
        let bytes = (value as u32).to_le_bytes();
        let src = &bytes[..(len as usize)];
        ctx.guest_memory_write("memory", offset as u64, src)?;
        Ok(vec![])
    }
}

/// Handler that reads `len` bytes from guest memory `"memory"`
/// at `offset` and returns them as a little-endian u32.
struct ReadAt;

#[async_trait]
impl CoreImportFn for ReadAt {
    async fn call(
        &self,
        ctx: &mut CoreImportContext<'_>,
        args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        let (offset, len) = match args.as_slice() {
            [CoreValue::I32(o), CoreValue::I32(l)] => (*o, *l),
            other => {
                return Err(RuntimeError::msg(format!(
                    "read_at: expected [I32, I32], got {other:?}"
                )));
            }
        };
        let mut buf = vec![0u8; len as usize];
        ctx.guest_memory_read("memory", offset as u64, &mut buf)?;
        let mut le = [0u8; 4];
        let n = buf.len().min(4);
        le[..n].copy_from_slice(&buf[..n]);
        Ok(vec![CoreValue::I32(u32::from_le_bytes(le) as i32)])
    }
}

/// Handler that captures the reported guest memory size via ctx
/// into a shared `Mutex`.
#[derive(Default)]
struct ReportSize {
    captured: Arc<Mutex<Option<u64>>>,
}

#[async_trait]
impl CoreImportFn for ReportSize {
    async fn call(
        &self,
        ctx: &mut CoreImportContext<'_>,
        _args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        let size = ctx.guest_memory_size("memory")?;
        *self.captured.lock().unwrap() = Some(size);
        Ok(vec![])
    }
}

/// Consolidated end-to-end coverage — three assertions in one
/// test fn, run serially within the same tokio runtime.
///
/// See the module docstring for why this is one fn and not three.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wamr_core_import_ctx_end_to_end() {
    // ── 1. Dynamic register path — 0xDEADBEEF round-trip. ────
    {
        let wasm: Vec<u8> = wat::parse_str(GUEST_WAT).expect("wat");
        let rt = WamrRuntime::new();
        let compiled = rt
            .compile_module(
                ComponentSource::Bytes {
                    bytes: Bytes::from(wasm),
                    name: Some("wamr-dynamic-write-then-read".into()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");

        let core_imports = CoreImports::new()
            .register(
                "env",
                "write_at",
                Arc::new(WriteAt) as Arc<dyn CoreImportFn>,
            )
            .register("env", "read_at", Arc::new(ReadAt) as Arc<dyn CoreImportFn>);
        let mut ctx = ExecutionContext::new();
        ctx.core_imports = core_imports;
        let mut instance = rt
            .instantiate_module(&compiled, ctx)
            .await
            .expect("instantiate");

        let out = instance.call_function("run", &[]).await.expect("call run");
        assert_eq!(
            out,
            vec![CoreValue::I32(0xDEADBEEFu32 as i32)],
            "dynamic dispatch round-trip"
        );
    }

    // ── 2. Static register path — same round-trip via monomorphized dispatch. ──
    {
        let wasm: Vec<u8> = wat::parse_str(GUEST_WAT).expect("wat");
        let rt = WamrRuntime::new();
        let compiled = rt
            .compile_module(
                ComponentSource::Bytes {
                    bytes: Bytes::from(wasm),
                    name: Some("wamr-static-write-then-read".into()),
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");

        let core_imports = CoreImports::new()
            .register_static("env", "write_at", WriteAt)
            .register_static("env", "read_at", ReadAt);
        let mut ctx = ExecutionContext::new();
        ctx.core_imports = core_imports;
        let mut instance = rt
            .instantiate_module(&compiled, ctx)
            .await
            .expect("instantiate");

        let out = instance.call_function("run", &[]).await.expect("run");
        assert_eq!(
            out,
            vec![CoreValue::I32(0xDEADBEEFu32 as i32)],
            "static dispatch round-trip"
        );
    }

    // ── 3. guest_memory_size returns bytes (not pages). ──────
    {
        let wat = r#"
            (module
              (import "env" "report_size" (func $r (param i32)))
              (memory (export "memory") 1)
              (func (export "run")
                i32.const 0
                call $r))
        "#;
        let wasm: Vec<u8> = wat::parse_str(wat).expect("wat");
        let rt = WamrRuntime::new();
        let compiled = rt
            .compile_module(
                ComponentSource::Bytes {
                    bytes: Bytes::from(wasm),
                    name: None,
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");

        let handler = ReportSize::default();
        let captured = handler.captured.clone();
        let core_imports = CoreImports::new().register(
            "env",
            "report_size",
            Arc::new(handler) as Arc<dyn CoreImportFn>,
        );
        let mut execution_ctx = ExecutionContext::new();
        execution_ctx.core_imports = core_imports;
        let mut instance = rt
            .instantiate_module(&compiled, execution_ctx)
            .await
            .expect("instantiate");
        let _ = instance.call_function("run", &[]).await.expect("run");
        assert_eq!(
            *captured.lock().unwrap(),
            Some(65_536),
            "guest_memory_size returns bytes for 1-page memory"
        );
    }
}
