//! Phase 6.13 Session 1 — end-to-end test for the
//! `CoreImportContext` surface on the v48 adapter.
//!
//! Exercises the guest-exports-memory pattern that tvm-wasm's
//! `raw_linker.rs` uses: guest exports a memory named `"memory"`;
//! a host import handler reaches into it via
//! `ctx.guest_memory_read` / `guest_memory_write`.
//!
//! Before Phase 6.13, this pattern had no wasmos path — the only
//! core-imports shape was `SharedMemoryImports` (host-provides-
//! memory). See the recon at
//! `docs/design/runtime-abstraction/phase-6-9-tvm-wasm-recon.md`
//! §"Discovered blocker on migration attempt" for the full
//! backstory.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use wasmos_runtime_api::{
    CompileOptions, ComponentSource, CoreImportContext, CoreImportFn, CoreImports, CoreValue,
    ExecutionContext, Runtime, RuntimeConfig, RuntimeError, RuntimeResult,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// Guest wat:
///   (module
///     (memory (export "memory") 1)
///     (import "env" "read_at" (func $read_at (param i32 i32) (result i32)))
///     (import "env" "write_at" (func $write_at (param i32 i32 i32)))
///     (func (export "run") (result i32)
///       ;; write 0xDEADBEEF as 4 bytes at offset 0
///       i32.const 0
///       i32.const 0xDEADBEEF
///       i32.const 4
///       call $write_at
///       ;; read 4 bytes back starting at offset 0; returns u32 value
///       i32.const 0
///       i32.const 4
///       call $read_at))
///
/// - `env::write_at(offset, value, len)` — host writes `len` bytes
///   of `value` starting at `offset` in guest memory.
/// - `env::read_at(offset, len)` — host reads `len` bytes from
///   `offset`, packs into a u32, returns.
///
/// Test asserts run() returns 0xDEADBEEF, proving the host wrote
/// the bytes AND read them back via the ctx-mediated path.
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

/// Host write_at(offset, value, len) — packs `value` as `len`
/// little-endian bytes and writes them into guest memory `"memory"`
/// at `offset`.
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
                    "write_at: expected [I32(offset), I32(value), I32(len)], got {other:?}"
                )));
            }
        };
        let bytes = (value as u32).to_le_bytes();
        let src = &bytes[..(len as usize)];
        ctx.guest_memory_write("memory", offset as u64, src)?;
        Ok(vec![])
    }
}

/// Host read_at(offset, len) — reads `len` bytes from guest
/// memory `"memory"` at `offset`, unpacks as little-endian u32,
/// returns.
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
                    "read_at: expected [I32(offset), I32(len)], got {other:?}"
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn write_then_read_round_trips_via_ctx() {
    let wasm: Vec<u8> = wat::parse_str(GUEST_WAT).expect("wat");
    let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("runtime");
    let compiled = rt
        .compile_module(
            ComponentSource::Bytes {
                bytes: Bytes::from(wasm),
                name: Some("write-then-read".into()),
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
    assert_eq!(out, vec![CoreValue::I32(0xDEADBEEFu32 as i32)]);
}

/// The recon's original blocker: a handler declaring it wants
/// memory access but pointing at a non-existent export gets a
/// clean error, not a panic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_guest_memory_errors_cleanly() {
    let wat = r#"
        (module
          ;; note: no exported memory
          (import "env" "grab" (func $grab))
          (func (export "run") call $grab))
    "#;
    let wasm: Vec<u8> = wat::parse_str(wat).expect("wat");
    let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("runtime");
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

    struct Grab;
    #[async_trait]
    impl CoreImportFn for Grab {
        async fn call(
            &self,
            ctx: &mut CoreImportContext<'_>,
            _args: Vec<CoreValue>,
        ) -> RuntimeResult<Vec<CoreValue>> {
            let mut buf = [0u8; 4];
            ctx.guest_memory_read("memory", 0, &mut buf)?;
            Ok(vec![])
        }
    }

    let core_imports =
        CoreImports::new().register("env", "grab", Arc::new(Grab) as Arc<dyn CoreImportFn>);
    let mut execution_ctx = ExecutionContext::new();
    execution_ctx.core_imports = core_imports;
    let mut instance = rt
        .instantiate_module(&compiled, execution_ctx)
        .await
        .expect("instantiate");

    // Wasmtime treats the host trap as a runtime-internal error;
    // the underlying "does not export a memory" message may be
    // obscured behind wasmtime's error wrapping. Assert only that
    // the call fails — the specific error propagation is
    // wasmtime's business, not the ctx's.
    let _err = instance
        .call_function("run", &[])
        .await
        .expect_err("must error");
}

/// Phase 6.13 perf follow-up — `with_guest_memory_mut` gives
/// zero-copy `&mut [u8]` access into guest memory. Consumers on
/// perf-hot paths (tvm-wasm's raw_linker) build data directly
/// into the slice without an intermediate buffer + memcpy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_guest_memory_mut_writes_zero_copy() {
    // Guest imports env::fill_at(offset, len) — host writes `len`
    // bytes of value `0xA5` starting at `offset` directly into
    // guest memory (no intermediate buffer). Guest returns the
    // first 4 bytes as a u32 to verify the write landed.
    let wat = r#"
        (module
          (import "env" "fill_at" (func $fill (param i32 i32)))
          (memory (export "memory") 1)
          (func (export "run") (result i32)
            i32.const 16
            i32.const 4
            call $fill
            i32.const 16
            i32.load))
    "#;
    let wasm: Vec<u8> = wat::parse_str(wat).expect("wat");
    let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("runtime");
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

    struct FillAt;
    #[async_trait]
    impl CoreImportFn for FillAt {
        async fn call(
            &self,
            ctx: &mut CoreImportContext<'_>,
            args: Vec<CoreValue>,
        ) -> RuntimeResult<Vec<CoreValue>> {
            let (offset, len) = match args.as_slice() {
                [CoreValue::I32(o), CoreValue::I32(l)] => (*o, *l),
                other => {
                    return Err(RuntimeError::msg(format!(
                        "fill_at: expected [I32, I32], got {other:?}"
                    )));
                }
            };
            ctx.with_guest_memory_mut("memory", offset as u64, len as u64, &mut |slice| {
                for byte in slice.iter_mut() {
                    *byte = 0xA5;
                }
                Ok(())
            })?;
            Ok(vec![])
        }
    }

    let core_imports =
        CoreImports::new().register("env", "fill_at", Arc::new(FillAt) as Arc<dyn CoreImportFn>);
    let mut execution_ctx = ExecutionContext::new();
    execution_ctx.core_imports = core_imports;
    let mut instance = rt
        .instantiate_module(&compiled, execution_ctx)
        .await
        .expect("instantiate");
    let out = instance.call_function("run", &[]).await.expect("run");
    // 4 bytes of 0xA5 little-endian = 0xA5A5A5A5
    assert_eq!(out, vec![CoreValue::I32(0xA5A5_A5A5_u32 as i32)]);
}

/// Zero-copy READ variant — `with_guest_memory` reads a slice
/// without allocating a `Vec<u8>` at the ctx boundary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_guest_memory_reads_without_alloc() {
    // Guest sets bytes 0..4 to 0xCAFEBABE-le, then calls
    // env::sum_bytes(0, 4) which reads them out and returns the
    // sum as i32. Verifies the callback's borrow of the slice
    // reaches the guest's actual memory bytes.
    let wat = r#"
        (module
          (import "env" "sum_bytes" (func $sum (param i32 i32) (result i32)))
          (memory (export "memory") 1)
          (func (export "run") (result i32)
            i32.const 0
            i32.const 0xCAFEBABE
            i32.store
            i32.const 0
            i32.const 4
            call $sum))
    "#;
    let wasm: Vec<u8> = wat::parse_str(wat).expect("wat");
    let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("runtime");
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

    struct SumBytes;
    #[async_trait]
    impl CoreImportFn for SumBytes {
        async fn call(
            &self,
            ctx: &mut CoreImportContext<'_>,
            args: Vec<CoreValue>,
        ) -> RuntimeResult<Vec<CoreValue>> {
            let (offset, len) = match args.as_slice() {
                [CoreValue::I32(o), CoreValue::I32(l)] => (*o, *l),
                other => {
                    return Err(RuntimeError::msg(format!(
                        "sum_bytes: expected [I32, I32], got {other:?}"
                    )));
                }
            };
            let mut sum: i32 = 0;
            ctx.with_guest_memory("memory", offset as u64, len as u64, &mut |slice| {
                for b in slice {
                    sum = sum.wrapping_add(*b as i32);
                }
                Ok(())
            })?;
            Ok(vec![CoreValue::I32(sum)])
        }
    }

    let core_imports = CoreImports::new().register(
        "env",
        "sum_bytes",
        Arc::new(SumBytes) as Arc<dyn CoreImportFn>,
    );
    let mut execution_ctx = ExecutionContext::new();
    execution_ctx.core_imports = core_imports;
    let mut instance = rt
        .instantiate_module(&compiled, execution_ctx)
        .await
        .expect("instantiate");
    let out = instance.call_function("run", &[]).await.expect("run");
    // 0xCAFEBABE little-endian = [0xBE, 0xBA, 0xFE, 0xCA]
    // Sum = 0xBE + 0xBA + 0xFE + 0xCA = 190 + 186 + 254 + 202 = 832
    assert_eq!(out, vec![CoreValue::I32(832)]);
}

/// Phase 6.13 Session 3 — `register_static<F>` monomorphized
/// dispatch path. Registers a handler by concrete type; the
/// adapter dispatches through a per-type fn pointer instead of
/// the trait-object vtable.
///
/// Semantic parity test — the same handler shape works
/// identically through `register` and `register_static`. Perf
/// win (if any) doesn't change outputs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn register_static_dispatches_same_result_as_register() {
    // Guest imports env::add_one(x) — host adds 1. Two runs:
    // once with `register` (dynamic), once with `register_static`
    // (monomorphized). Both should return the same u32.
    let wat = r#"
        (module
          (import "env" "add_one" (func $add (param i32) (result i32)))
          (memory (export "memory") 1)
          (func (export "run") (param i32) (result i32)
            local.get 0
            call $add))
    "#;
    let wasm: Vec<u8> = wat::parse_str(wat).expect("wat");

    struct AddOne;
    #[async_trait]
    impl CoreImportFn for AddOne {
        async fn call(
            &self,
            _ctx: &mut CoreImportContext<'_>,
            args: Vec<CoreValue>,
        ) -> RuntimeResult<Vec<CoreValue>> {
            match args.as_slice() {
                [CoreValue::I32(x)] => Ok(vec![CoreValue::I32(x + 1)]),
                other => Err(RuntimeError::msg(format!("bad args: {other:?}"))),
            }
        }
    }

    // Dynamic-dispatch registration.
    let dynamic_result = {
        let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("rt");
        let compiled = rt
            .compile_module(
                ComponentSource::Bytes {
                    bytes: Bytes::from(wasm.clone()),
                    name: None,
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        let core_imports = CoreImports::new().register(
            "env",
            "add_one",
            Arc::new(AddOne) as Arc<dyn CoreImportFn>,
        );
        let mut ctx = ExecutionContext::new();
        ctx.core_imports = core_imports;
        let mut instance = rt.instantiate_module(&compiled, ctx).await.expect("inst");
        instance
            .call_function("run", &[CoreValue::I32(41)])
            .await
            .expect("call")
    };

    // Monomorphized-dispatch registration.
    let static_result = {
        let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("rt");
        let compiled = rt
            .compile_module(
                ComponentSource::Bytes {
                    bytes: Bytes::from(wasm.clone()),
                    name: None,
                },
                CompileOptions::default(),
            )
            .await
            .expect("compile");
        // register_static takes handler by value — no Arc wrapping
        // at the consumer site.
        let core_imports = CoreImports::new().register_static("env", "add_one", AddOne);
        let mut ctx = ExecutionContext::new();
        ctx.core_imports = core_imports;
        let mut instance = rt.instantiate_module(&compiled, ctx).await.expect("inst");
        instance
            .call_function("run", &[CoreValue::I32(41)])
            .await
            .expect("call")
    };

    assert_eq!(dynamic_result, vec![CoreValue::I32(42)]);
    assert_eq!(static_result, vec![CoreValue::I32(42)]);
    assert_eq!(dynamic_result, static_result);
}

/// Static registrations coexist with dynamic ones — same
/// `CoreImports` can hold both. The adapter installs both paths.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn register_static_and_dynamic_coexist_in_same_core_imports() {
    let wat = r#"
        (module
          (import "env" "static_fn" (func $s (param i32) (result i32)))
          (import "env" "dynamic_fn" (func $d (param i32) (result i32)))
          (memory (export "memory") 1)
          (func (export "run") (param i32) (result i32)
            local.get 0
            call $s
            call $d))
    "#;
    let wasm: Vec<u8> = wat::parse_str(wat).expect("wat");

    struct AddTwo;
    #[async_trait]
    impl CoreImportFn for AddTwo {
        async fn call(
            &self,
            _ctx: &mut CoreImportContext<'_>,
            args: Vec<CoreValue>,
        ) -> RuntimeResult<Vec<CoreValue>> {
            match args.as_slice() {
                [CoreValue::I32(x)] => Ok(vec![CoreValue::I32(x + 2)]),
                other => Err(RuntimeError::msg(format!("bad args: {other:?}"))),
            }
        }
    }
    struct AddTen;
    #[async_trait]
    impl CoreImportFn for AddTen {
        async fn call(
            &self,
            _ctx: &mut CoreImportContext<'_>,
            args: Vec<CoreValue>,
        ) -> RuntimeResult<Vec<CoreValue>> {
            match args.as_slice() {
                [CoreValue::I32(x)] => Ok(vec![CoreValue::I32(x + 10)]),
                other => Err(RuntimeError::msg(format!("bad args: {other:?}"))),
            }
        }
    }

    let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("rt");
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
    let core_imports = CoreImports::new()
        .register_static("env", "static_fn", AddTwo)
        .register(
            "env",
            "dynamic_fn",
            Arc::new(AddTen) as Arc<dyn CoreImportFn>,
        );
    // Guardrail: both paths registered → CoreImports len = 2
    assert_eq!(core_imports.len(), 2);
    let mut ctx = ExecutionContext::new();
    ctx.core_imports = core_imports;
    let mut instance = rt.instantiate_module(&compiled, ctx).await.expect("inst");
    // run(30) = ((30 + 2) + 10) = 42
    let out = instance
        .call_function("run", &[CoreValue::I32(30)])
        .await
        .expect("call");
    assert_eq!(out, vec![CoreValue::I32(42)]);
}

/// The ctx supplies guest_memory_size — verify it returns bytes
/// (not pages) and matches the declared 1-page (65536-byte) memory.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_memory_size_returns_bytes() {
    let wat = r#"
        (module
          (import "env" "report_size" (func $r (param i64)))
          (memory (export "memory") 1)
          (func (export "run") (i64.const 0) call $r))
    "#;
    let wasm: Vec<u8> = wat::parse_str(wat).expect("wat");
    let rt = WasmtimeV48Runtime::new(RuntimeConfig::default()).expect("runtime");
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
    let _ = instance.call_function("run", &[]).await.expect("call run");
    assert_eq!(*captured.lock().unwrap(), Some(65_536));
}
