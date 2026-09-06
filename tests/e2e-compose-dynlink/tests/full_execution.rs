//! Full-stack end-to-end test — drives the composed guest through
//! resolve_by_id + invoke to a real echo provider and asserts on
//! the returned response length.
//!
//! Composition (per `verify-compose.sh` [5/6]):
//!
//!   guest-demo-compose-dynlink.wasm  (imports compose:dynlink/linker)
//!     ⊕ compose-dynlink-adapter.wasm (satisfies compose:dynlink/linker,
//!                                     imports wasmos:runtime + host:bootstrap)
//!       ⊕ adapter-wasmtime.wasm      (satisfies wasmos:runtime,
//!                                     imports host:wasmtime)
//!         → composed_full.wasm       (residual: host:wasmtime +
//!                                     host:bootstrap + WASI)
//!
//! Residuals get wired here via the top-level `wasmos-runtime`
//! crate's `add_all_to_linker` (host:wasmtime + host:bootstrap +
//! everything else the wasmos runtime provides) plus
//! `wasmtime_wasi::add_to_linker_sync` for WASI. Then we populate
//! `HostState.bootstrap.artifacts` with the echo-provider bytes
//! under the name `"nested"` (matching what the guest resolves via
//! `linker.resolve-by-id("nested")`) and instantiate.
//!
//! The guest returns `bytes.len() as s32` from
//! `handle("echo", b"hello")`. Response is `b"hello"` verbatim,
//! len = 5. Test asserts `run() == 5`.
//!
//! `#[ignore]`d cleanly when the composed fixtures are missing —
//! matches the sibling `tests/e2e-audit-wasm/` convention.

#![allow(deprecated)]

use std::path::Path;

use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::WasiCtxBuilder;

use wasmos_runtime::internal::{HostState, add_all_to_linker};
use wasmos_runtime::{BootstrapArtifact, BootstrapCtx, CapsCtx, GrantsCtx};

/// The guest demo resolves this exact id via
/// `linker.resolve-by-id`. Must match `resolve_by_id("nested")` in
/// `examples/guest-demo-compose-dynlink/src/lib.rs`.
const PROVIDER_ID: &str = "nested";

/// Role marker the compose-dynlink-adapter filters
/// `bootstrap.list-artifacts` on. Must match the role check in
/// `crates/compose-dynlink-adapter/src/lib.rs`.
const PROVIDER_ROLE: &str = "compose-dynlink-provider";

/// Guest's `handle("echo", b"hello")` echoes the payload; response
/// is 5 bytes; guest returns `bytes.len() as s32`.
const EXPECTED_RESPONSE_LEN: i32 = 5;

#[tokio::test(flavor = "multi_thread")]
async fn compose_dynlink_full_stack_roundtrip() {
    let composed = match target_wasm(
        "compose_dynlink_adapter.composed_full.wasm",
        "run tests/e2e-compose-dynlink/verify-compose.sh (updates through step 5/6)",
    ) {
        Some(p) => p,
        None => return, // skipped w/ message
    };
    let provider = match target_wasm(
        "echo_provider_compose_dynlink.wasm",
        "run tests/e2e-compose-dynlink/verify-compose.sh (updates through step 6/6)",
    ) {
        Some(p) => p,
        None => return,
    };

    let provider_bytes = std::fs::read(&provider).expect("read echo-provider");
    let composed_bytes = std::fs::read(&composed).expect("read composed_full");

    let engine = Engine::new(&Config::new()).expect("build wasmtime engine");
    let component = Component::from_binary(&engine, &composed_bytes)
        .expect("compile composed_full component");

    // BootstrapCtx pre-populated with the echo provider under
    // "nested" — the id the guest resolves. Empty digest string
    // matches the wasmos-runtime convention for "embedder didn't
    // compute one." size in the artifact-descriptor is derived from
    // `bytes.len()` at dispatch time.
    let mut bootstrap = BootstrapCtx::default();
    bootstrap.artifacts.insert(
        PROVIDER_ID.to_string(),
        BootstrapArtifact {
            role: PROVIDER_ROLE.to_string(),
            digest: String::new(),
            bytes: provider_bytes,
        },
    );

    // WASI needs to be attached to the SAME HostState via the
    // wasmos-runtime crate's builder pattern.
    let mut wasi_builder = WasiCtxBuilder::new();
    wasi_builder.inherit_stdio();
    let wasi = wasi_builder.build();

    // Use HostState::with_wasi so wasi_p2 gets initialised (the
    // shortcut sets both p1 + p2 wasi contexts on the same
    // HostState). Then chain in the bootstrap ctx with the
    // populated artifact table.
    let state = HostState::with_wasi(wasi).with_bootstrap(bootstrap);
    let _ = (CapsCtx::default(), GrantsCtx::default()); // unused — defaults inline

    let mut store = Store::new(&engine, state);
    let mut linker: Linker<HostState> = Linker::new(&engine);

    // WASI baseline — provides wasi:cli / wasi:io / wasi:clocks /
    // wasi:filesystem / wasi:random imports the composed component
    // pulled in. Async variant matches the wasmos-runtime engine
    // config (which turns async_support on unconditionally).
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .expect("wire WASI into linker");

    // Everything wasmos-runtime knows how to satisfy — host:wasmtime
    // primitives (trap/types/engine/store/refs/module/component/...),
    // host:bootstrap (populated above), host:caps, host:grants,
    // runtime_info. Enough for the composed_full.wasm to have every
    // import wired.
    add_all_to_linker(&mut linker, |s| s)
        .expect("wire wasmos-runtime host imports into linker");

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect(
            "instantiate composed_full — a linker error here means \
             either the artifact list didn't match wasmos:runtime's \
             expected imports, or a wasi:* import wasn't in the \
             wasmtime_wasi::p2::add_to_linker_async set",
        );

    // The composed guest exports `run: func() -> s32`. Look it up +
    // call it. Return value: guest's `resolve_by_id + invoke` chain
    // result — echo returns 5 bytes, guest returns 5.
    let run = instance
        .get_typed_func::<(), (i32,)>(&mut store, "run")
        .expect("run: func() -> s32 export missing");
    let (rv,) = run.call_async(&mut store, ()).await.expect(
        "run() trapped — likely means the compose-dynlink-adapter's \
         invoke fell through the value-channel gap or the provider \
         instantiation failed inside the wasmos:runtime layer",
    );

    assert_eq!(
        rv, EXPECTED_RESPONSE_LEN,
        "guest ran but returned the wrong length. Guest maps its \
         resolve+invoke result to bytes.len() as s32; negative \
         values are documented step-failure codes (-1 resolve, \
         -2 invoke) in examples/guest-demo-compose-dynlink/src/lib.rs",
    );
}

fn target_wasm(basename: &str, hint: &str) -> Option<std::path::PathBuf> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let ws_root = Path::new(&manifest)
        .ancestors()
        .find(|p| p.join("Cargo.lock").exists() && p.join("crates").exists())
        .expect("locate workspace root");
    let path = ws_root.join("target").join("wasm32-wasip1").join("release").join(basename);
    if !path.exists() {
        eprintln!(
            "skipping compose_dynlink_full_stack_roundtrip: {basename} not present at {} — {hint}",
            path.display()
        );
        return None;
    }
    Some(path)
}
