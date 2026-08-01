//! End-to-end test: instrumented guest + `PeriodicYieldHandler` +
//! Wasmtime adapter.
//!
//! Compiles a hand-authored WAT module that runs a tight counter loop
//! calling a helper on every iteration. Instruments it via
//! `wasm-continuity-instrument`. Wires it up with a
//! [`PeriodicYieldHandler`] whose interval is 50ms and the adapter from
//! this crate.
//!
//! Success criteria:
//! * The trap fires within ~100ms of `run.call` starting — proves the
//!   periodic handler actually triggers `RequestFreeze` in the running
//!   guest.
//! * Before the trap, the guest's counter reached a non-trivial value —
//!   proves the loop got to actually run between yields (i.e. the trap
//!   didn't fire on the very first yield or block the guest from making
//!   progress).
//! * The trap's message matches [`YIELD_TRAP_REASON`] — proves the trap
//!   came from *our* adapter (not, say, an unrelated Wasmtime interrupt).

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use wasm_continuity_driver::{PeriodicYieldHandler, SubstrateYieldHandler};
use wasm_continuity_instrument::{InstrumentConfig, instrument};
use wasm_continuity_preemption_wasmtime::{YIELD_TRAP_REASON, link_yield_handler};
use wasmtime::{Config, Engine, Linker, Module, Store};

/// Guest with a counter written into linear memory and an outer loop
/// that increments it on every iteration via a helper call. `run`
/// never returns voluntarily — only the trap raised by the yield
/// handler can end it.
const GUEST_WAT: &str = r#"
(module
  (memory (export "mem") 1)
  (func $bump
    ;; mem[0..4] += 1
    (i32.store
      (i32.const 0)
      (i32.add (i32.load (i32.const 0)) (i32.const 1))))
  (func (export "run")
    (loop $again
      (call $bump)
      (br $again))))
"#;

/// A "big enough" counter to prove the loop ran between yields rather
/// than tripping the trap on the first tick. `PeriodicYieldHandler`
/// won't request a freeze before its interval elapses (50ms below),
/// during which time even a debug-mode guest should trivially hit
/// tens of thousands of iterations. The threshold here is very
/// conservative so it doesn't flake on a busy CI machine.
const MIN_ITERATIONS_BEFORE_TRAP: u32 = 1_000;

#[test]
fn periodic_yield_handler_traps_within_100ms_after_meaningful_progress() {
    let raw_wasm = wat::parse_str(GUEST_WAT).expect("parse WAT");
    let instrumented = instrument(&raw_wasm, &InstrumentConfig::default()).expect("instrument");

    // Explicit epoch-interruption OFF — the ONLY preemption in play is
    // the injected yield trap. If this test passes it can only be
    // because the periodic handler flipped to RequestFreeze and the
    // adapter turned that into a trap.
    let mut config = Config::new();
    config.epoch_interruption(false);
    let engine = Engine::new(&config).expect("engine");
    let module = Module::from_binary(&engine, &instrumented).expect("module");

    let handler = Arc::new(PeriodicYieldHandler::new(Duration::from_millis(50)));
    let handler_dyn: Arc<dyn SubstrateYieldHandler> = handler.clone();

    let mut linker: Linker<()> = Linker::new(&engine);
    link_yield_handler(&mut linker, handler_dyn).expect("bind yield import");

    let mut store = Store::new(&engine, ());
    let instance = linker
        .instantiate(&mut store, &module)
        .expect("instantiate");
    let run = instance
        .get_typed_func::<(), ()>(&mut store, "run")
        .expect("get run");
    let mem = instance
        .get_memory(&mut store, "mem")
        .expect("get mem export");

    let start = Instant::now();
    let outcome = run.call(&mut store, ());
    let elapsed = start.elapsed();

    let err = outcome.expect_err("run() must trap on the periodic yield");

    // 1. The trap must be our trap — the message from the adapter.
    let err_msg = format!("{err:?}");
    assert!(
        err_msg.contains(YIELD_TRAP_REASON),
        "trap error should carry YIELD_TRAP_REASON; got: {err_msg}"
    );

    // 2. The trap must fire soon after the interval elapses. The
    //    handler is armed for 50ms; give it 100ms of headroom so a
    //    slow CI machine doesn't flake.
    assert!(
        elapsed < Duration::from_millis(150),
        "trap fired too late: {elapsed:?} (interval=50ms; ceiling=150ms)"
    );

    // 3. The counter in linear memory should be well above the
    //    minimum threshold — proves the loop got to actually run
    //    between yield calls.
    let mut buf = [0u8; 4];
    mem.read(&mut store, 0, &mut buf).expect("read counter");
    let observed = u32::from_le_bytes(buf);
    eprintln!(
        "e2e: trap fired after elapsed={elapsed:?}, counter={observed}, msg={err_msg}"
    );
    assert!(
        observed >= MIN_ITERATIONS_BEFORE_TRAP,
        "counter should be >= {MIN_ITERATIONS_BEFORE_TRAP}, got {observed} \
         (elapsed={elapsed:?})"
    );
}
