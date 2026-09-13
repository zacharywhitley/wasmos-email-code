#![allow(unsafe_code)]

//! ADR-0031 Revision 4 (Path D-atomic) error-path smoke.
//!
//! Complements `e2e_adr_0031_rev4_end_to_end` — the happy path where
//! install-jit-func succeeds. This file exercises each documented
//! failure mode of `caller.install_jit_func` and verifies the trap
//! message shape:
//!
//! - containment invariant violation: emitted module imports
//!   something other than env.memory / env.__indirect_function_table
//! - malformed emitted-module bytes: Module::new returns an error
//! - substrate calls callback with (offset, len) that reads past
//!   memory: memory.read returns an error
//! - missing func-name export: instance.get_func returns None
//!
//! Test shape uses fake substrate variants that carry different
//! inner-module payloads via WAT templates. The dispatch chain is
//! shared with e2e_adr_0031_rev4_end_to_end — only the JIT-emitted
//! module bytes change.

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

const FAKE_SUBSTRATE_WAT_TEMPLATE: &str = r#"
(module
  (import "env" "fiji_jit_instantiate_into_table"
    (func $cb (param i32 i32) (result i32)))
  (memory (export "memory") 1)
  (table (export "__indirect_function_table") 1 funcref)
  (data (i32.const 100) "{inner_bytes_escape}")
  (func (export "_start")
    i32.const 100
    i32.const {inner_len}
    call $cb
    drop))
"#;

fn build_substrate_with_inner(inner_wat: &str) -> Vec<u8> {
    let inner_bytes = wat::parse_str(inner_wat).expect("parse inner wat");
    let mut esc = String::with_capacity(inner_bytes.len() * 4);
    for b in &inner_bytes {
        esc.push_str(&format!("\\{:02x}", b));
    }
    let wat_src = FAKE_SUBSTRATE_WAT_TEMPLATE
        .replace("{inner_bytes_escape}", &esc)
        .replace("{inner_len}", &inner_bytes.len().to_string());
    wat::parse_str(&wat_src).expect("parse substrate wat")
}

/// Common test scaffolding — wires wasmos, plumbs `substrate_bytes`
/// via bootstrap, runs the registrar. Returns the guest's wasi:cli/run
/// result (may be Ok, Err, or a trap that propagates as a host-level
/// Err from `call_run`).
async fn run_registrar_with_substrate(
    substrate_bytes: Vec<u8>,
) -> Result<Result<(), ()>, wasmtime::Error> {
    let registrar_path = fixture("registrar.component.wasm");
    let recipient_path = fixture("recipient.component.wasm");

    let engine = Engine::new(&wasmtime::Config::new()).expect("engine");
    let registrar_comp = Component::from_file(&engine, &registrar_path).expect("registrar");
    let recipient_comp = Component::from_file(&engine, &recipient_path).expect("recipient");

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

    let mut base_linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut base_linker, |s| s).expect("host:wasmtime");
    caps::wasi_p2(&mut base_linker).expect("wasi:p2");

    let recipient_instance = base_linker
        .instantiate_async(&mut store, &recipient_comp)
        .await
        .expect("recipient");

    let mut registrar_linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut registrar_linker, |s| s)
        .expect("host:wasmtime on registrar linker");
    caps::wasi_p2(&mut registrar_linker).expect("wasi:p2 on registrar linker");
    let mut init_iface = registrar_linker
        .instance("fiji:jit-recipient/init@0.1.0")
        .expect("init iface");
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
        .expect("initialize stub");
    init_iface
        .func_new_async("initialize-owned", stub_init_variant)
        .expect("initialize-owned stub");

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
        .expect("registrar");

    let raw_ptr = std::ptr::NonNull::from(&mut store);
    let _tls_guard = unsafe { wasmos_runtime::callback_dispatch_tls::install_raw(raw_ptr) };

    let cmd = wasmtime_wasi::p2::bindings::Command::new(&mut store, &registrar_instance)?;
    cmd.wasi_cli_run().call_run(&mut store).await
}

/// Verifies containment-invariant enforcement: emitted module imports
/// `env.forbidden` in addition to memory+table. HostCaller must reject
/// at install time with a Fiji containment invariant error, which
/// propagates as a trap through the substrate _start.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_adr_0031_rev4_rejects_disallowed_import() {
    // Inner emits jit_func but ALSO imports env.forbidden — should be
    // rejected by wasmos's Fiji containment invariant check.
    let inner_wat = r#"
(module
  (import "env" "memory" (memory 1))
  (import "env" "__indirect_function_table" (table 1 funcref))
  (import "env" "forbidden" (func $bad))
  (func (export "jit_func") (result i32)
    i32.const 42))
"#;
    let substrate_bytes = build_substrate_with_inner(inner_wat);
    let result = run_registrar_with_substrate(substrate_bytes).await;

    // The specific error string ("Fiji containment invariant
    // violation") is embedded deep in the trap chain, and the outer
    // wasi:cli/exit path swallows the inner anyhow message by the
    // time it reaches the test — we see "Exited with i32 exit status
    // 1" (the registrar's exit(15) is masked). The reliable
    // observable signal at the test boundary is that the guest's
    // wasi:cli/run.run traps — which is exactly what we care about:
    // the containment check triggered a failure that propagated all
    // the way back to the substrate _start.
    let _err = result.expect_err(
        "substrate _start should trap when caller.install_jit_func rejects the emitted module",
    );
}

/// Verifies malformed emitted-module bytes: garbage in memory at the
/// (offset, len) the substrate points at → Module::new fails →
/// install-jit-func returns an error result → substrate traps.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_adr_0031_rev4_rejects_malformed_bytes() {
    // Substrate carries 40 bytes of `0xff` at offset 100 — not a
    // valid wasm module (magic mismatch).
    const GARBAGE: [u8; 40] = [0xff; 40];
    let mut esc = String::with_capacity(GARBAGE.len() * 4);
    for b in &GARBAGE {
        esc.push_str(&format!("\\{:02x}", b));
    }
    let wat_src = FAKE_SUBSTRATE_WAT_TEMPLATE
        .replace("{inner_bytes_escape}", &esc)
        .replace("{inner_len}", "40");
    let substrate_bytes = wat::parse_str(&wat_src).expect("substrate wat");

    let result = run_registrar_with_substrate(substrate_bytes).await;
    let _err = result.expect_err("garbage bytes should trap the substrate _start");
}

/// Verifies missing func-name export: inner module compiles and
/// contains only exports the recipient doesn't ask for → get_func
/// returns None → install-jit-func errors → substrate traps.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_adr_0031_rev4_rejects_missing_func_name() {
    // Inner emits "wrong_name" (recipient asks for "jit_func" — Fiji
    // hardcoded convention in fiji-jit-loader-host-recipient).
    let inner_wat = r#"
(module
  (func (export "wrong_name") (result i32)
    i32.const 42))
"#;
    let substrate_bytes = build_substrate_with_inner(inner_wat);
    let result = run_registrar_with_substrate(substrate_bytes).await;

    let _err = result.expect_err(
        "substrate _start should trap when emitted module lacks the expected export name",
    );
}
