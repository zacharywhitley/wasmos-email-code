#![allow(unsafe_code)]

//! ADR-0031 Revision 4 (Path D-atomic) end-to-end SUCCESS smoke.
//!
//! Sibling of `e2e_adr_0031_separate_instances`. That test proves the
//! Rev 2 registrar/recipient dispatch chain works; this test proves
//! that when a REAL fake substrate is plumbed via bootstrap-artifact,
//! the substrate's callback into `env.fiji_jit_instantiate_into_table`
//! dispatches through wasmos's `handle-linker-callback-ext`, which
//! calls `caller.install_jit_func`, which does the compile +
//! instantiate + table.grow atomically inside wasmos.
//!
//! Verification signals (any one is sufficient):
//! - The registrar's wasi:cli/run returns Ok(())
//! - The registrar's stderr shows the substrate's `_start` completed
//! - The substrate's re-exports (`memory`, `__indirect_function_table`)
//!   are discoverable at dispatch time (caller.get_export)
//!
//! The fake substrate is intentionally minimal (~200 bytes) — imports
//! the callback, embeds an inner "JIT-emitted" wasm module in a data
//! section, calls the callback at _start with (offset, len) → gets an
//! install index → drops it → returns.
//!
//! This exercises the full Rev 4 chain in the ADR-0031 dispatch:
//! substrate → linker-callback closure → dispatch_to_recipient (ext
//! path with HostCaller ResourceAny) → recipient's
//! handle_linker_callback_ext → caller.install_jit_func → wasmos's
//! HostCaller impl → Module::new + Fiji containment check +
//! Linker::instantiate + Table::grow.

use std::path::PathBuf;

use wasmos_runtime::internal::{caps, HostState};
use wasmos_runtime::{BootstrapArtifact, BootstrapCtx};
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};

fn fixture(name: &str) -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/fixtures/adr-0031");
    p.push(name);
    p
}

/// Fake substrate WAT source. The data section carries the inner
/// "JIT-emitted" module produced by `inner_jit_module_bytes()`.
///
/// The substrate:
/// - Imports env.fiji_jit_instantiate_into_table (i32 i32) -> i32
/// - Exports memory as "memory" (Rev 4 canonical name)
/// - Exports the indirect table as "__indirect_function_table"
///   (Rev 4 canonical name)
/// - `_start` copies the inner module bytes into memory at offset 100
///   via active data segment (implicit), then calls the callback,
///   drops the install index, returns.
///
/// The `{inner_bytes_escape}` placeholder is substituted with the
/// escaped-hex form of `inner_jit_module_bytes()` at test time.
const FAKE_SUBSTRATE_WAT_TEMPLATE: &str = r#"
(module
  (import "env" "fiji_jit_instantiate_into_table"
    (func $cb (param i32 i32) (result i32)))
  (memory (export "memory") 1)
  (table (export "__indirect_function_table") 1 funcref)
  (data (i32.const 100) "{inner_bytes_escape}")
  (func (export "_start")
    i32.const 100    ;; mem_offset
    i32.const {inner_len} ;; byte_len
    call $cb
    drop))
"#;

/// Inner "JIT-emitted" module source. When wasmos's
/// `caller.install_jit_func` runs, it compiles these bytes,
/// instantiates the module sharing the substrate's memory + table,
/// and grows the table with a funcref pointing at `jit_func`.
///
/// The Fiji containment invariant permits only
/// `env.memory` + `env.__indirect_function_table` as imports. This
/// module imports both (to prove Rev 4 handles them) and exports
/// `jit_func` returning 42.
const INNER_JIT_WAT: &str = r#"
(module
  (import "env" "memory" (memory 1))
  (import "env" "__indirect_function_table" (table 1 funcref))
  (func (export "jit_func") (result i32)
    i32.const 42))
"#;

fn inner_jit_module_bytes() -> Vec<u8> {
    wat::parse_str(INNER_JIT_WAT).expect("compile inner JIT wat")
}

fn fake_substrate_bytes() -> Vec<u8> {
    let inner = inner_jit_module_bytes();
    let inner_len = inner.len();
    // Escape each byte as \xx for the WAT data segment string.
    let mut esc = String::with_capacity(inner.len() * 4);
    for b in &inner {
        esc.push_str(&format!("\\{:02x}", b));
    }
    let wat_src = FAKE_SUBSTRATE_WAT_TEMPLATE
        .replace("{inner_bytes_escape}", &esc)
        .replace("{inner_len}", &inner_len.to_string());
    wat::parse_str(&wat_src).expect("compile fake substrate wat")
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_adr_0031_rev4_ext_dispatch_succeeds() {
    let registrar_path = fixture("registrar.component.wasm");
    let recipient_path = fixture("recipient.component.wasm");
    if !registrar_path.exists() || !recipient_path.exists() {
        panic!(
            "missing Rev 4 fixtures at {registrar_path:?} / {recipient_path:?}. \
             Rebuild fiji-jit-loader-host-registrar + fiji-jit-loader-host-recipient \
             and copy their .wasm outputs to tests/fixtures/adr-0031/."
        );
    }

    let engine = Engine::new(&wasmtime::Config::new()).expect("engine");
    let registrar_comp =
        Component::from_file(&engine, &registrar_path).expect("load registrar component");
    let recipient_comp =
        Component::from_file(&engine, &recipient_path).expect("load recipient component");

    // Wire the fake substrate as a bootstrap-artifact so the
    // registrar's `bootstrap::get_artifact` returns real bytes.
    let substrate_bytes = fake_substrate_bytes();
    let mut bootstrap = BootstrapCtx::default();
    bootstrap.artifacts.insert(
        "fiji:substrate.libjvm-jit.wasm".to_string(),
        BootstrapArtifact {
            role: "fiji:substrate".to_string(),
            digest: String::new(),
            bytes: substrate_bytes,
        },
    );

    let wasi_ctx = wasmtime_wasi::WasiCtxBuilder::new().inherit_stdio().build();
    let mut store = Store::new(
        &engine,
        HostState::with_wasi(wasi_ctx).with_bootstrap(bootstrap),
    );

    // Base linker with host:wasmtime + host:bootstrap + host:caps +
    // host:grants + wasi:p2.
    let mut base_linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut base_linker, |s| s)
        .expect("wire wasmos host:wasmtime");
    caps::wasi_p2(&mut base_linker).expect("wire wasi:p2");

    // Instantiate the recipient FIRST — same discipline as the
    // separate-instances test — so its exports are live before any
    // callback dispatch fires.
    let recipient_instance = base_linker
        .instantiate_async(&mut store, &recipient_comp)
        .await
        .expect("instantiate recipient");

    // Build a registrar-side linker with an init-stub. The recipient's
    // init interface is unused by Rev 4 (no ownership transfer), but
    // the registrar's WIT still imports it — we stub both variants so
    // the registrar's imports resolve at instantiate time even though
    // the code paths that would call them are dead in Rev 4.
    let mut registrar_linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut registrar_linker, |s| s)
        .expect("wire wasmos host:wasmtime on registrar linker");
    caps::wasi_p2(&mut registrar_linker).expect("wire wasi:p2 on registrar linker");
    let mut init_iface = registrar_linker
        .instance("fiji:jit-recipient/init@0.1.0")
        .expect("declare init interface");
    fn stub_init_variant<'a>(
        mut store: wasmtime::StoreContextMut<'a, HostState>,
        _ty: wasmtime::component::types::ComponentFunc,
        args: &'a [Val],
        results: &'a mut [Val],
    ) -> Box<dyn std::future::Future<Output = wasmtime::Result<()>> + Send + 'a> {
        let mut handles: Vec<wasmtime::component::ResourceAny> = Vec::new();
        for v in args {
            if let Val::Resource(r) = v {
                handles.push(*r);
            }
        }
        let results_write = if !results.is_empty() {
            Some(&mut results[0])
        } else {
            None
        };
        Box::new(async move {
            for r in handles {
                r.resource_drop_async(&mut store).await.ok();
            }
            if let Some(slot) = results_write {
                *slot = Val::Result(Ok(None));
            }
            Ok(())
        })
    }
    init_iface
        .func_new_async("initialize", stub_init_variant)
        .expect("wire initialize stub");
    init_iface
        .func_new_async("initialize-owned", stub_init_variant)
        .expect("wire initialize-owned stub");

    // Register the recipient in HostState BEFORE running the registrar.
    {
        let hs: &mut HostState = store.data_mut();
        hs.callback_recipient_uris
            .insert("fiji:jit-loader-recipient".to_string(), 1);
        hs.callback_recipients.insert(1, recipient_instance);
        hs.next_callback_recipient_cap = 1;
    }

    let registrar_instance = registrar_linker
        .instantiate_async(&mut store, &registrar_comp)
        .await
        .expect("instantiate registrar");

    // ADR-0031 embedder wire-up — install the outer store pointer in
    // TLS so linker-callback closures reach it.
    let raw_ptr = std::ptr::NonNull::from(&mut store);
    let _tls_guard = unsafe { wasmos_runtime::callback_dispatch_tls::install_raw(raw_ptr) };

    // Run the registrar's wasi:cli/run. With bootstrap-artifact wired,
    // the registrar:
    //   1. reads the fake substrate bytes from bootstrap
    //   2. registers env.fiji_jit_instantiate_into_table via
    //      define_func_with_callback_ext (Rev 4 path)
    //   3. instantiates the fake substrate (which imports the callback
    //      + the memory/table the outer module exports)
    //   4. drives the substrate's _start
    //   5. substrate's _start calls the callback with (100, N) →
    //      dispatch fires → recipient.handle_linker_callback_ext →
    //      caller.install_jit_func → HostCaller impl instantiates the
    //      inner module sharing memory+table + grows the table
    //   6. substrate drops the install index, returns
    let cmd = wasmtime_wasi::p2::bindings::Command::new(&mut store, &registrar_instance)
        .expect("bind wasi Command on registrar");
    let guest_result = cmd
        .wasi_cli_run()
        .call_run(&mut store)
        .await
        .expect("registrar wasi:cli/run.run must succeed at the host level");

    assert_eq!(
        guest_result,
        Ok(()),
        "registrar's main should complete cleanly through Rev 4 ext dispatch — \
         non-Ok means substrate _start trapped, dispatch failed, or install_jit_func \
         hit an error (containment invariant / no-substrate-memory / etc.)"
    );
}
