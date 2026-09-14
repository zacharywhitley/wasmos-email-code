//! The acid test for the Track #1(b) MVP.
//!
//! Compile a hand-authored WAT module containing a tight infinite loop
//! that calls a helper function on every iteration. Instrument it via
//! `wasm-continuity-instrument`. Run it in Wasmtime with a host-supplied
//! yield function that counts invocations and traps after N.
//!
//! Success criterion: the tight loop, which is not a Wasm safe-point
//! from Wasmtime's perspective (no epoch-check API is used here), is
//! interrupted by the trap because instrumentation put a preemption
//! seam at every function-call boundary. The counter reaches at least
//! `TRAP_AFTER` before the trap fires.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use wasm_continuity_instrument::{
    instrument, InstrumentConfig, YIELD_IMPORT_MODULE, YIELD_IMPORT_NAME,
};
use wasmtime::{
    Caller, Config, Engine, Error as WasmtimeError, Linker, Module, Result as WasmtimeResult, Store,
};

const TRAP_AFTER: usize = 100;

/// A hand-authored guest with an outer infinite loop calling a
/// helper on every iteration. The `run` export never returns
/// voluntarily — only an external interrupt can end it, which in this
/// test is the trap the instrumented yield host function raises.
const GUEST_WAT: &str = r#"
(module
  (func $helper
    ;; deliberately empty — its only purpose is to be a call target so
    ;; the injected yield-at-entry fires every iteration.
    )
  (func (export "run")
    (loop $again
      (call $helper)
      (br $again))))
"#;

#[test]
fn instrumented_tight_loop_can_be_interrupted_by_yield_trap() {
    // Compile the WAT.
    let raw_wasm = wat::parse_str(GUEST_WAT).expect("parse WAT");

    // Instrument.
    let cfg = InstrumentConfig::default();
    let instrumented = instrument(&raw_wasm, &cfg).expect("instrument");

    // Sanity check the transformation actually put yields where we
    // expect. Both $helper and $run should get a call-yield at entry.
    let mut n_yields = 0;
    for payload in wasmparser::Parser::new(0).parse_all(&instrumented) {
        if let wasmparser::Payload::CodeSectionEntry(body) = payload.expect("parse") {
            let mut ops = body.get_operators_reader().expect("ops");
            // First operator should be a call to funcidx 0 — the
            // yield import (added at the end of the imports list;
            // yield is the only function import so funcidx 0).
            let first = ops.read().expect("first op");
            if let wasmparser::Operator::Call { function_index: 0 } = first {
                n_yields += 1;
            }
        }
    }
    assert_eq!(n_yields, 2, "expected yields injected into both bodies");

    // Wasmtime setup.
    let mut config = Config::new();
    // Turn OFF epoch interruption — we want to prove the *only*
    // preemption mechanism in play is the instrumentation. If this
    // still preempts, it can only be because our injected yield host
    // trapped.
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
                    // Return an error, which becomes a trap that
                    // propagates out of the guest's `run` call.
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
        .get_typed_func::<(), ()>(&mut store, "run")
        .expect("get run");

    // Call. We expect this to trap (i.e. return Err).
    let outcome = run.call(&mut store, ());
    let err = outcome.expect_err("run() should have been trapped by the yield trap");

    let observed = counter.load(Ordering::SeqCst);
    assert!(
        observed >= TRAP_AFTER,
        "yield fired at least TRAP_AFTER={TRAP_AFTER} times before trap; observed={observed}, \
         underlying trap: {err:?}"
    );
}
