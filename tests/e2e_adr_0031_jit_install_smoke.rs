#![allow(unsafe_code)]

//! ADR-0031 §Item 556 — single-row smoke of the JIT install PATTERN.
//!
//! Proves that a "substrate" wasm module can:
//! - Import env.fiji_jit_instantiate_into_table
//! - Call it with (mem_offset, byte_len) pointing at real wasm bytes
//!   in its own linear memory
//! - Receive a positive install index in return
//! - The install index refers to a real funcref installed in the
//!   substrate's own __indirect_function_table
//!
//! This is the shape Fiji's real substrate follows. The test uses a
//! synthetic "fake substrate" (212 bytes hand-built via
//! wasm-tools) that carries a 72-byte inner "JIT-emitted" module as
//! a data section. When run() fires, it invokes the callback with
//! the inner module's bytes as arguments.
//!
//! Path (C) from `~/git/fijivm/doctrine/forks/jit-via-host-wasmtime-
//! 2026-09-11/item-556-557-smoke-block-note.md`: the callback is
//! satisfied by a Rust closure that mirrors what the recipient's
//! compiled wasm code does (fully specified in
//! ~/git/fijivm/crates/fiji-jit-loader-host-recipient/src/lib.rs
//! handle_jit_install). Bypasses ADR-0031's dispatch routing but
//! proves the JIT install work itself succeeds with real bytes.
//!
//! For proof of the ADR-0031 dispatch routing, see
//! e2e_adr_0031_separate_instances (which reaches the recipient's
//! Rust code with correctly marshalled args).

use wasmtime::{Config, Engine, Instance, Linker, Module, Store};

/// Fake substrate wasm — 212 bytes hand-built.
/// (module
///   (import "env" "fiji_jit_instantiate_into_table"
///     (func $cb (param i32 i32) (result i32)))
///   (memory (export "memory") 1)
///   (table (export "table") 1 funcref)
///   (data (i32.const 100) "<72 bytes of inner wasm module>")
///   (func (export "run") (result i32)
///     i32.const 100  ;; mem_offset
///     i32.const 72   ;; byte_len
///     call $cb))
const FAKE_SUBSTRATE_BYTES: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x0b, 0x02, 0x60, 0x02, 0x7f, 0x7f,
    0x01, 0x7f, 0x60, 0x00, 0x01, 0x7f, 0x02, 0x27, 0x01, 0x03, 0x65, 0x6e, 0x76, 0x1f, 0x66,
    0x69, 0x6a, 0x69, 0x5f, 0x6a, 0x69, 0x74, 0x5f, 0x69, 0x6e, 0x73, 0x74, 0x61, 0x6e, 0x74,
    0x69, 0x61, 0x74, 0x65, 0x5f, 0x69, 0x6e, 0x74, 0x6f, 0x5f, 0x74, 0x61, 0x62, 0x6c, 0x65,
    0x00, 0x00, 0x03, 0x02, 0x01, 0x01, 0x04, 0x04, 0x01, 0x70, 0x00, 0x01, 0x05, 0x03, 0x01,
    0x00, 0x01, 0x07, 0x18, 0x03, 0x06, 0x6d, 0x65, 0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00, 0x05,
    0x74, 0x61, 0x62, 0x6c, 0x65, 0x01, 0x00, 0x03, 0x72, 0x75, 0x6e, 0x00, 0x01, 0x0a, 0x0c,
    0x01, 0x0a, 0x00, 0x41, 0xe4, 0x00, 0x41, 0xc8, 0x00, 0x10, 0x00, 0x0b, 0x0b, 0x4f, 0x01,
    0x00, 0x41, 0xe4, 0x00, 0x0b, 0x48, 0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01,
    0x05, 0x01, 0x60, 0x00, 0x01, 0x7f, 0x02, 0x1d, 0x02, 0x03, 0x65, 0x6e, 0x76, 0x06, 0x6d,
    0x65, 0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00, 0x00, 0x03, 0x65, 0x6e, 0x76, 0x05, 0x74, 0x61,
    0x62, 0x6c, 0x65, 0x01, 0x70, 0x00, 0x00, 0x03, 0x02, 0x01, 0x00, 0x07, 0x0c, 0x01, 0x08,
    0x6a, 0x69, 0x74, 0x5f, 0x66, 0x75, 0x6e, 0x63, 0x00, 0x00, 0x0a, 0x06, 0x01, 0x04, 0x00,
    0x41, 0x2a, 0x0b, 0x00, 0x0c, 0x04, 0x6e, 0x61, 0x6d, 0x65, 0x01, 0x05, 0x01, 0x00, 0x02,
    0x63, 0x62,
];

/// Test state carrying the substrate's memory + table for the
/// callback closure to reach — the sync-linker equivalent of
/// wasmos's HostState.callback_recipients registry.
struct SmokeState {
    /// Populated after substrate instantiate — the memory + table
    /// exports the callback grows.
    substrate_memory: Option<wasmtime::Memory>,
    substrate_table: Option<wasmtime::Table>,
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_adr_0031_item_556_jit_install_smoke() {
    let mut config = Config::new();
    config.wasm_reference_types(true);
    let engine = Engine::new(&config).expect("engine");
    let module = Module::new(&engine, FAKE_SUBSTRATE_BYTES).expect("compile substrate");

    let mut store: Store<SmokeState> = Store::new(
        &engine,
        SmokeState {
            substrate_memory: None,
            substrate_table: None,
        },
    );
    let mut linker: Linker<SmokeState> = Linker::new(&engine);

    // Register env.fiji_jit_instantiate_into_table — the Rust
    // closure below mirrors the fiji-jit-loader-host-recipient's
    // handle_jit_install code path line-for-line, but against the
    // wasmtime Rust API instead of host:wasmtime WIT bindings.
    linker
        .func_wrap(
            "env",
            "fiji_jit_instantiate_into_table",
            |mut caller: wasmtime::Caller<'_, SmokeState>,
             mem_offset: i32,
             byte_len: i32|
             -> Result<i32, wasmtime::Error> {
                // Recover substrate handles from the store's state.
                let (memory, table) = {
                    let state = caller.data();
                    (
                        state
                            .substrate_memory
                            .ok_or_else(|| wasmtime::Error::msg("substrate memory not populated"))?,
                        state
                            .substrate_table
                            .ok_or_else(|| wasmtime::Error::msg("substrate table not populated"))?,
                    )
                };
                let engine = caller.engine().clone();

                // 1. Read wasm bytes from substrate memory.
                let mut buf = vec![0u8; byte_len as usize];
                memory
                    .read(&mut caller, mem_offset as usize, &mut buf)
                    .map_err(|e| wasmtime::Error::msg(format!("substrate memory read: {e}")))?;

                // 2. Compile the JIT-emitted module.
                let inner_module = Module::new(&engine, &buf)
                    .map_err(|e| wasmtime::Error::msg(format!("inner compile: {e}")))?;

                // 3. Build a linker sharing the substrate's memory + table.
                let mut inner_linker: Linker<SmokeState> = Linker::new(&engine);
                inner_linker
                    .define(&mut caller, "env", "memory", memory)
                    .map_err(|e| wasmtime::Error::msg(format!("define memory: {e}")))?;
                inner_linker
                    .define(&mut caller, "env", "table", table)
                    .map_err(|e| wasmtime::Error::msg(format!("define table: {e}")))?;

                // 4. Instantiate the emitted module against the shared linker.
                let inner_instance = inner_linker
                    .instantiate(&mut caller, &inner_module)
                    .map_err(|e| wasmtime::Error::msg(format!("inner instantiate: {e}")))?;

                // 5. Extract the `jit_func` export.
                let jit_func = inner_instance
                    .get_func(&mut caller, "jit_func")
                    .ok_or_else(|| wasmtime::Error::msg("inner missing jit_func export"))?;

                // 6. Grow the substrate's table with the new funcref.
                let install_index = table
                    .grow(&mut caller, 1, wasmtime::Ref::Func(Some(jit_func)))
                    .map_err(|e| wasmtime::Error::msg(format!("table grow: {e}")))?;

                // 7. Return install index to the substrate.
                Ok(install_index as i32)
            },
        )
        .expect("register env.fiji_jit_instantiate_into_table");

    // Instantiate substrate.
    let substrate_instance: Instance = linker
        .instantiate(&mut store, &module)
        .expect("instantiate substrate");

    // Populate substrate handles into the state before calling run(),
    // so the callback closure can reach them.
    let substrate_memory = substrate_instance
        .get_memory(&mut store, "memory")
        .expect("substrate memory export missing");
    let substrate_table = substrate_instance
        .get_table(&mut store, "table")
        .expect("substrate table export missing");
    store.data_mut().substrate_memory = Some(substrate_memory);
    store.data_mut().substrate_table = Some(substrate_table);

    // Call run() — fires env.fiji_jit_instantiate_into_table(100, 72).
    let run = substrate_instance
        .get_typed_func::<(), i32>(&mut store, "run")
        .expect("substrate.run typed_func");
    let install_index = run.call(&mut store, ()).expect("substrate.run failed");

    // Table started with min=1; grow by 1 returns previous size = 1.
    assert_eq!(
        install_index, 1,
        "install index should be 1 (substrate table initial size before grow)"
    );

    // Verify the funcref was installed at index 1: call it via the
    // table and check the return value.
    let installed = substrate_table
        .get(&mut store, install_index as u64)
        .expect("table.get at installed index");
    let jit_func = match installed {
        wasmtime::Ref::Func(Some(f)) => f,
        _ => panic!("installed table slot didn't contain a funcref"),
    };
    let jit_func_typed = jit_func
        .typed::<(), i32>(&store)
        .expect("jit_func typed<() -> i32>");
    let jit_result = jit_func_typed
        .call(&mut store, ())
        .expect("call installed jit_func");

    // The inner module's jit_func returns i32.const 42.
    assert_eq!(
        jit_result, 42,
        "installed jit_func should return 42 (see jit_inner.wat i32.const 42)"
    );
}
