#![allow(unsafe_code)]

//! ADR-0031 Revision 4 real-substrate smoke — attempts to run Fiji's
//! actual `libjvm-jit.wasm` through the Rev 4 dispatch chain.
//!
//! Purpose: surface the concrete blockers that separate the Rev 4
//! synthetic-substrate happy path (`e2e_adr_0031_rev4_end_to_end`)
//! from a real-substrate run. Expected blockers (per fork plan
//! `~/git/fijivm/doctrine/forks/jit-via-host-wasmtime-2026-09-11/
//! item-3-substrate-integration-plan.md` §Step 3):
//!
//! 1. **wasi:p1 gap** — libjvm-jit.wasm is wasm32-wasip1 PIC and
//!    imports the full wasi_snapshot_preview1 surface. Wasmos's
//!    `host:wasmtime` linker doesn't currently expose
//!    wasi:preview1 add-to-linker to guest code, so instantiate
//!    fails with unresolved wasi_snapshot_preview1.* imports.
//!
//! 2. **JIT hook absence** — the 0.5.4 ship cut had a no-JIT ceiling
//!    (per FijiVM memory §v224); the JIT-install callback may not
//!    be compiled into the committed binary. Check with
//!    `wasm-objdump -x build/libjvm-jit.wasm | grep fiji_jit`.
//!
//! Test outcome:
//! - Marked ignored so it doesn't block CI. Run with
//!   `cargo test --test e2e_adr_0031_rev4_real_substrate -- --ignored`
//! - On failure, prints the specific error that blocks — that's the
//!   ACTUAL signal, not the test's Ok/Fail verdict.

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

fn fiji_repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("wasmos parent")
        .join("fijivm")
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "real-substrate smoke — expected to surface wasi:p1 + JIT-hook blockers"]
async fn e2e_adr_0031_rev4_real_substrate_surfaces_blockers() {
    let substrate_path = fiji_repo().join("build/libjvm-jit.wasm");
    if !substrate_path.exists() {
        eprintln!(
            "[real-substrate smoke] libjvm-jit.wasm not found at {}. Skipping.",
            substrate_path.display()
        );
        return;
    }
    let substrate_bytes = std::fs::read(&substrate_path).expect("read libjvm-jit.wasm");
    eprintln!(
        "[real-substrate smoke] loaded {} bytes from {}",
        substrate_bytes.len(),
        substrate_path.display()
    );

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

    let cmd = wasmtime_wasi::p2::bindings::Command::new(&mut store, &registrar_instance)
        .expect("bind wasi Command");
    let result = cmd.wasi_cli_run().call_run(&mut store).await;

    // Print the ACTUAL error — that's what this test is for.
    match result {
        Ok(Ok(())) => {
            eprintln!("[real-substrate smoke] registrar run returned Ok(Ok(())); \
                       substrate ran through Rev 4 dispatch chain cleanly");
        }
        Ok(Err(())) => {
            eprintln!("[real-substrate smoke] registrar run returned Ok(Err(())); \
                       substrate exited with non-zero rc — inspect stderr for cause");
        }
        Err(e) => {
            eprintln!(
                "[real-substrate smoke] registrar run trapped at host level:\n{:#}",
                e
            );
        }
    }
}
