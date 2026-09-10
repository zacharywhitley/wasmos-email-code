//! ADR-0029 Phase 6.5.e follow-up (2026-09-02) — end-to-end
//! test for the memory-limit-tripped signal.
//!
//! Girder's `classify_wasmos_failure` used to pattern-match
//! `rust_oom` / `handle_alloc_error` in the guest backtrace to
//! detect memory-exhaustion traps — fragile because it assumes
//! a Rust guest. This first-class signal lets any consumer
//! read the flag directly from the Instance after a
//! `call_export` returns Err.

use std::time::Duration;

use wasmos_runtime_api::{
    ComponentSource, ExecutionContext, ExecutionLimits, Runtime, RuntimeConfig,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

/// Guest that grows its linear memory by N pages then reads
/// a byte at (N*64KiB - 1). The memory grow will be vetoed by
/// wasmos's ResourceLimiter when N*64KiB > ExecutionLimits::
/// memory_bytes; the guest then traps on the out-of-bounds
/// read (its memory is smaller than expected).
const GROW_WAT: &str = r#"
(component
  (core module $M
    (memory (export "mem") 1 32)
    (func (export "hog") (result i32)
      ;; grow memory by 16 pages (1MiB) — will be vetoed if limit < 17 pages
      (drop (memory.grow (i32.const 16)))
      ;; Try to read at 500KiB (won't exist if grow was vetoed) — trap
      (i32.load (i32.const 512000))))
  (core instance $mi (instantiate $M))
  (func (export "hog") (result s32) (canon lift (core func $mi "hog")))
)
"#;

#[tokio::test(flavor = "multi_thread")]
async fn memory_limit_trip_flag_set_after_veto() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig {
        epoch_tick_period: Some(Duration::from_millis(10)),
        ..Default::default()
    })?;
    let wasm = wat::parse_str(GROW_WAT)?;
    let compiled = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: wasmos_runtime_api::Bytes::from(wasm),
                name: None,
            },
            Default::default(),
        )
        .await?;

    // Cap at ~256KiB (4 pages of 64KiB) — the 16-page grow will
    // be vetoed. The guest then traps on the out-of-bounds read.
    let ctx = ExecutionContext {
        limits: ExecutionLimits {
            memory_bytes: Some(256 * 1024),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut instance = runtime.instantiate(&compiled, ctx).await?;

    // Pre-call: no trip yet.
    assert!(
        !instance.memory_limit_tripped(),
        "trip flag must be false pre-call"
    );

    let result = instance.call_export("hog", &[]).await;

    assert!(
        result.is_err(),
        "guest should trap on out-of-bounds read after grow veto; got Ok({result:?})"
    );

    // Post-call: the ResourceLimiter vetoed the grow, so the
    // trip flag must be set. This is the primary assertion.
    assert!(
        instance.memory_limit_tripped(),
        "memory_limit_tripped() must be true after ResourceLimiter vetoes a memory.grow \
         beyond ExecutionLimits::memory_bytes"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_limit_trip_flag_stays_false_when_within_budget()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())?;

    // A trivial guest that doesn't grow memory. The trip flag
    // must stay false throughout.
    let wasm = wat::parse_str(
        r#"(component
              (core module $M (func (export "noop") ))
              (core instance $mi (instantiate $M))
              (func (export "noop") (canon lift (core func $mi "noop")))
            )"#,
    )?;
    let compiled = runtime
        .compile_component(
            ComponentSource::Bytes {
                bytes: wasmos_runtime_api::Bytes::from(wasm),
                name: None,
            },
            Default::default(),
        )
        .await?;

    let ctx = ExecutionContext {
        limits: ExecutionLimits {
            memory_bytes: Some(256 * 1024),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut instance = runtime.instantiate(&compiled, ctx).await?;
    let _ = instance.call_export("noop", &[]).await?;
    assert!(
        !instance.memory_limit_tripped(),
        "memory_limit_tripped() must stay false when the guest never grows past the limit"
    );
    Ok(())
}
