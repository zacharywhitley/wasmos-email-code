// Test invokes the ADR-0031 §Embedder wire-up which is `unsafe` by
// design. See sibling e2e_adr_0031_prototype.rs.
#![allow(unsafe_code)]

//! ADR-0031 end-to-end SUCCESS smoke — registrar + recipient as
//! separate component instances (not wac-composed).
//!
//! The sibling `e2e_adr_0031_prototype.rs` loads a wac-composed
//! fixture where registrar and recipient are the same top-level
//! component Instance; the callback dispatch fires but trips
//! wasmtime's per-Instance reentrancy check exactly as ADR-0031
//! §Revision 2 §The flaw predicted.
//!
//! This test proves the fix: with registrar and recipient as
//! separate Instances in the same store, the callback dispatch
//! completes end-to-end without reentrancy.
//!
//! The recipient's init export is stubbed via a host-provided
//! `Linker::instance("fiji:jit-recipient/init@0.1.0")` closure
//! that returns Ok. The recipient's real init state persistence
//! (design (A) with wit-bindgen 0.44's borrow<T> resource shape)
//! is orthogonal to proving the ADR-0031 dispatch chain.

use std::path::PathBuf;

use wasmos_runtime::internal::{caps, HostState};
use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Engine, Store};

fn fixture(name: &str) -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/fixtures/adr-0031");
    p.push(name);
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_adr_0031_separate_instances_dispatch_succeeds() {
    let registrar_path = fixture("registrar.component.wasm");
    let recipient_path = fixture("recipient.component.wasm");
    if !registrar_path.exists() || !recipient_path.exists() {
        panic!(
            "missing separate-instance fixtures. Regenerate via:\n\
             cd ~/git/fijivm && cargo build --release --target wasm32-wasip2 \\\n\
               -p fiji-jit-loader-host-registrar \\\n\
               -p fiji-jit-loader-host-recipient && \\\n\
             cp crates/fiji-jit-loader-host-registrar/target/wasm32-wasip2/release/\\\n\
                fiji-jit-loader-host-registrar.wasm \\\n\
                ~/git/wasmos/tests/fixtures/adr-0031/registrar.component.wasm && \\\n\
             cp crates/fiji-jit-loader-host-recipient/target/wasm32-wasip2/release/\\\n\
                fiji_jit_loader_host_recipient.wasm \\\n\
                ~/git/wasmos/tests/fixtures/adr-0031/recipient.component.wasm"
        );
    }

    let engine = Engine::new(&wasmtime::Config::new()).expect("engine");

    let registrar_comp =
        Component::from_file(&engine, &registrar_path).expect("load registrar component");
    let recipient_comp =
        Component::from_file(&engine, &recipient_path).expect("load recipient component");

    let wasi_ctx = wasmtime_wasi::WasiCtxBuilder::new().inherit_stdio().build();
    let mut store = Store::new(&engine, HostState::with_wasi(wasi_ctx));

    // Base linker with host:wasmtime + host:bootstrap + host:caps +
    // host:grants + wasi:p2.
    let mut base_linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut base_linker, |s| s)
        .expect("wire wasmos host:wasmtime");
    caps::wasi_p2(&mut base_linker).expect("wire wasi:p2");

    // Instantiate the recipient FIRST — it's the ADR-0031
    // callback-recipient, and we need its handle-linker-callback
    // export live in the store before the registrar starts firing
    // callbacks against it.
    let recipient_instance = base_linker
        .instantiate_async(&mut store, &recipient_comp)
        .await
        .expect("instantiate recipient");

    // Build a registrar-side linker that extends the base with a
    // stub `fiji:jit-recipient/init@0.1.0#initialize` — the
    // registrar imports this and calls it after outer-module
    // instantiate, before the inner-module callback smoke.
    //
    // Stubbing (returns Ok) is sufficient because the recipient's
    // real init state persistence is orthogonal to ADR-0031's
    // dispatch chain. The design-A owned-handle variant is a
    // separate follow-up.
    let mut registrar_linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::add_all_to_linker(&mut registrar_linker, |s| s)
        .expect("wire wasmos host:wasmtime on registrar linker");
    caps::wasi_p2(&mut registrar_linker).expect("wire wasi:p2 on registrar linker");
    let mut init_iface = registrar_linker
        .instance("fiji:jit-recipient/init@0.1.0")
        .expect("declare init interface");
    init_iface
        .func_new_async(
            "initialize",
            |mut store: wasmtime::StoreContextMut<'_, HostState>,
             _ty: wasmtime::component::types::ComponentFunc,
             args: &[Val],
             results: &mut [Val]| {
                // Copy the ResourceAny handles out of args (ResourceAny
                // is Copy) so we can drop them inside the async block.
                let mut borrows: Vec<wasmtime::component::ResourceAny> = Vec::new();
                for v in args {
                    if let Val::Resource(r) = v {
                        borrows.push(*r);
                    }
                }
                let results_write = if !results.is_empty() {
                    Some(&mut results[0])
                } else {
                    None
                };
                Box::new(async move {
                    // Drop each borrow handle so wasmtime doesn't
                    // complain about leaked borrow handles.
                    for r in borrows {
                        r.resource_drop_async(&mut store).await.ok();
                    }
                    if let Some(slot) = results_write {
                        *slot = Val::Result(Ok(None));
                    }
                    Ok(())
                })
            },
        )
        .expect("wire initialize stub");

    // Register the recipient in HostState BEFORE running the
    // registrar — the registrar's first ADR-0031 call is
    // resolve_callback_recipient, which needs the URI mapping.
    {
        let hs: &mut HostState = store.data_mut();
        hs.callback_recipient_uris
            .insert("fiji:jit-loader-recipient".to_string(), 1);
        hs.callback_recipients.insert(1, recipient_instance);
        hs.next_callback_recipient_cap = 1;
    }

    // Now instantiate the registrar against its own linker.
    let registrar_instance = registrar_linker
        .instantiate_async(&mut store, &registrar_comp)
        .await
        .expect("instantiate registrar");

    // ADR-0031 embedder wire-up — install the outer store pointer
    // in TLS so linker-callback closures can reach it.
    let raw_ptr = std::ptr::NonNull::from(&mut store);
    let _tls_guard =
        unsafe { wasmos_runtime::callback_dispatch_tls::install_raw(raw_ptr) };

    // Run the registrar's wasi:cli/run. Now with:
    //   - registrar in Instance A
    //   - recipient in Instance B (distinct)
    //   - callback dispatch routes A -> B, no reentrancy trap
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
        "registrar's main should complete cleanly; guest signaled failure via wasi:cli/exit"
    );
}
