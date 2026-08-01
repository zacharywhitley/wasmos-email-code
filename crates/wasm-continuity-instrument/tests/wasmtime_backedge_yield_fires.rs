//! Acid test for the loop-back-edge follow-up (#2).
//!
//! Compile a hand-authored WAT module whose infinite loop is
//! straight-line arithmetic — no function call inside the loop body.
//! With MVP entry-only instrumentation, the loop cannot be preempted:
//! the yield fires exactly once (on function entry) and then execution
//! spins forever. With `inject_at_loop_backedge = true`, the branch at
//! the bottom of the loop gets a yield before it, so every iteration
//! goes through the substrate-supplied trampoline and preemption is
//! possible.
//!
//! Success criterion: the tight arithmetic loop, which is not a Wasm
//! safe-point from Wasmtime's perspective, is interrupted by the yield
//! trap after roughly `TRAP_AFTER` iterations. This is the case that
//! function-entry-only instrumentation cannot handle — the guest never
//! calls another function, so entry-yield fires once and then the
//! loop is opaque.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use wasm_continuity_instrument::{
    InstrumentConfig, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME, instrument,
};
use wasmtime::{
    Caller, Config, Engine, Error as WasmtimeError, Linker, Module, Result as WasmtimeResult,
    Store,
};

const TRAP_AFTER: usize = 100;

/// A guest whose infinite loop does only arithmetic + a back-edge —
/// no function call inside the loop. Entry-yield fires once and then
/// nothing preempts. Back-edge yield fires on every iteration.
const GUEST_WAT: &str = r#"
(module
  (func (export "spin") (local $x i32)
    (loop $again
      (local.set $x (i32.add (local.get $x) (i32.const 1)))
      (br $again))))
"#;

#[test]
fn tight_arithmetic_loop_can_be_interrupted_with_backedge_yield() {
    let raw_wasm = wat::parse_str(GUEST_WAT).expect("parse WAT");

    // Instrument WITH back-edge yields enabled. Also keep entry-yields
    // on so we test the full config (this is the shape guest builds
    // will use).
    let mut cfg = InstrumentConfig::default();
    cfg.inject_at_function_entry = true;
    cfg.inject_at_loop_backedge = true;
    let instrumented = instrument(&raw_wasm, &cfg).expect("instrument");

    // Sanity: the code section should contain at least two Call(0)
    // instructions — one at entry, one before the back-edge branch.
    let mut n_yield_calls = 0;
    for payload in wasmparser::Parser::new(0).parse_all(&instrumented) {
        if let wasmparser::Payload::CodeSectionEntry(body) = payload.expect("parse") {
            let mut ops = body.get_operators_reader().expect("ops");
            while !ops.eof() {
                let op = ops.read().expect("op");
                if let wasmparser::Operator::Call { function_index: 0 } = op {
                    n_yield_calls += 1;
                }
            }
        }
    }
    assert!(
        n_yield_calls >= 2,
        "expected at least 2 yield calls (entry + back-edge); got {n_yield_calls}"
    );

    let mut config = Config::new();
    // Turn OFF epoch interruption so the only preemption mechanism is
    // instrumentation.
    config.epoch_interruption(false);
    let engine = Engine::new(&config).expect("engine");
    let module = Module::from_binary(&engine, &instrumented).expect("module");

    let counter = Arc::new(AtomicUsize::new(0));
    let counter_for_host = counter.clone();

    let mut linker: Linker<()> = Linker::new(&engine);
    linker
        .func_wrap(
            YIELD_IMPORT_MODULE,
            YIELD_IMPORT_NAME,
            move |_caller: Caller<'_, ()>| -> WasmtimeResult<()> {
                let previous = counter_for_host.fetch_add(1, Ordering::SeqCst);
                let now = previous + 1;
                if now > TRAP_AFTER {
                    return Err(WasmtimeError::msg(format!(
                        "yield-triggered preemption after {now} calls"
                    )));
                }
                Ok(())
            },
        )
        .expect("host func");

    let mut store = Store::new(&engine, ());
    let instance = linker
        .instantiate(&mut store, &module)
        .expect("instantiate");
    let run = instance
        .get_typed_func::<(), ()>(&mut store, "spin")
        .expect("get spin");

    // Call. We expect this to trap.
    let outcome = run.call(&mut store, ());
    let err = outcome.expect_err("spin() should have been trapped by the yield trap");

    let observed = counter.load(Ordering::SeqCst);
    assert!(
        observed >= TRAP_AFTER,
        "yield fired at least TRAP_AFTER={TRAP_AFTER} times before trap; observed={observed}, \
         underlying trap: {err:?}"
    );
}
