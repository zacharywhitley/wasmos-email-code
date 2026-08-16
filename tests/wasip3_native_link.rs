//! Native-link smoke: instantiate `wasi-p3-sockets-cm` on wasmtime
//! with the new `caps::wasip2_host` + `caps::wasmos_runtime_timers`
//! wiring.
//!
//! Complements `wasip3_smoke.rs`, which only asserts that each `-cm`
//! parses + exposes the expected export/import shape. This test goes
//! further: it actually resolves all imports natively and calls
//! `Linker::instantiate_async`. If the `wasip2:host/primitives` /
//! `wasmos:runtime/timers` Host trait signatures ever drift out of
//! sync with the WIT the guest was built against, instantiation fails
//! here with a missing-import error at test time (rather than at first
//! use months later).
//!
//! Coverage is limited to instantiation on purpose: exercising the
//! `wasi:sockets/*` exports needs a full wasi-p3 async runtime driver
//! wired to the returned `stream<ip-address>` / `tcp-socket` resources
//! — future work. This test is the "link succeeds and no host op was
//! left unimplemented at the WIT level" gate.
//!
//! Source of the component:
//!   $ cd ../wasi-rs && just build-wasip3-cm sockets
//! Override the target directory with WASI_RS_TARGET (default
//! `../wasi-rs/target/wasm32-unknown-unknown/release`), same convention
//! as `wasip3_smoke.rs`.

#![allow(deprecated)]

use std::path::PathBuf;

use wasmtime::component::{Component, Linker, Val};
use wasmtime::{Config, Engine, Store};
use wasmos_runtime::{caps, HostState};

fn wasip3_target_dir() -> PathBuf {
    if let Ok(v) = std::env::var("WASI_RS_TARGET") {
        return PathBuf::from(v);
    }
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop();
    p.push("wasi-rs/target/wasm32-unknown-unknown/release");
    p
}

fn sockets_cm_path() -> PathBuf {
    let mut p = wasip3_target_dir();
    p.push("wasi_p3_sockets_cm.component.wasm");
    p
}

fn filesystem_cm_path() -> PathBuf {
    let mut p = wasip3_target_dir();
    p.push("wasi_p3_filesystem_cm.component.wasm");
    p
}

fn clocks_cm_path() -> PathBuf {
    let mut p = wasip3_target_dir();
    p.push("wasi_p3_clocks_cm.component.wasm");
    p
}

fn random_cm_path() -> PathBuf {
    let mut p = wasip3_target_dir();
    p.push("wasi_p3_random_cm.component.wasm");
    p
}

fn make_engine() -> Engine {
    let mut config = Config::new();
    config.wasm_component_model(true);
    // `Config::async_support` is a no-op in wasmtime 47 (async is
    // always on when instantiate_async is called); phase1.rs still
    // calls it under the same deprecation. Left off here.
    Engine::new(&config).expect("engine")
}

fn wire_wasip3_imports(
    engine: &Engine,
    include_timers: bool,
) -> Linker<HostState> {
    let mut linker: Linker<HostState> = Linker::new(engine);
    caps::wasip2_host(&mut linker, |s| s)
        .expect("wire wasip2:host/primitives natively");
    if include_timers {
        caps::wasmos_runtime_timers(&mut linker, |s| s)
            .expect("wire wasmos:runtime/timers natively");
    }
    linker
}

#[tokio::test(flavor = "multi_thread")]
async fn wasi_p3_sockets_cm_links_and_instantiates() {
    let path = sockets_cm_path();
    if !path.exists() {
        eprintln!(
            "SKIP wasi_p3_sockets_cm_links_and_instantiates: \
             {} not found. Build via:\n  \
             cd ../wasi-rs && just build-wasip3-cm sockets",
            path.display()
        );
        return;
    }

    let engine = make_engine();
    let component = Component::from_file(&engine, &path)
        .expect("load wasi_p3_sockets_cm.component.wasm");
    let linker = wire_wasip3_imports(&engine, true);
    let mut store = Store::new(&engine, HostState::new());

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate wasi-p3-sockets-cm on native wasmtime");

    // Sanity-check the two exports the wasip3_smoke `expected_exports`
    // set already covers. `get_export_index` here also proves the
    // store's ambient instance table saw them under their canonical
    // names — matches what a downstream caller would look up.
    let _ = instance
        .get_export_index(&mut store, None, "wasi:sockets/types@0.3.0")
        .expect("wasi:sockets/types@0.3.0 export must be present");
    let _ = instance
        .get_export_index(&mut store, None, "wasi:sockets/ip-name-lookup@0.3.0")
        .expect("wasi:sockets/ip-name-lookup@0.3.0 export must be present");
}

#[tokio::test(flavor = "multi_thread")]
async fn wasi_p3_filesystem_cm_links_and_instantiates() {
    let path = filesystem_cm_path();
    if !path.exists() {
        eprintln!(
            "SKIP wasi_p3_filesystem_cm_links_and_instantiates: \
             {} not found. Build via:\n  \
             cd ../wasi-rs && just build-wasip3-cm filesystem",
            path.display()
        );
        return;
    }

    let engine = make_engine();
    let component = Component::from_file(&engine, &path)
        .expect("load wasi_p3_filesystem_cm.component.wasm");
    // filesystem-cm imports wasip2:host/primitives only (no timers —
    // fs ops in the WIT are blocking, no would-block yield loop).
    let linker = wire_wasip3_imports(&engine, false);

    // Wire one preopen so `wasi:filesystem/preopens.get-directories`
    // reaches our native `fs-preopen-count` / `fs-preopen-name`
    // impls and returns a non-empty list.
    let tmp = tempfile::tempdir().expect("mktemp preopen");
    let host = HostState::new().with_preopens(vec![
        ("/preopen".to_string(), tmp.path().to_path_buf()),
    ]);
    let mut store = Store::new(&engine, host);

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate wasi-p3-filesystem-cm on native wasmtime");

    // Presence checks — same set the wasip3_smoke expected_exports
    // asserts.
    let types_ix = instance
        .get_export_index(&mut store, None, "wasi:filesystem/types@0.3.0")
        .expect("wasi:filesystem/types@0.3.0 export must be present");
    let _ = types_ix;
    let preopens_ix = instance
        .get_export_index(&mut store, None, "wasi:filesystem/preopens@0.3.0")
        .expect("wasi:filesystem/preopens@0.3.0 export must be present");

    // End-to-end: call get-directories() and inspect the returned
    // list<tuple<descriptor, string>>. Descriptors are opaque
    // resources — we only unpack the string component to prove the
    // preopen names round-trip through wit-bindgen canonical-ABI
    // lift/lower AND our fs-preopen-name Host impl.
    let get_dirs_ix = instance
        .get_export_index(
            &mut store,
            Some(&preopens_ix),
            "get-directories",
        )
        .expect("find preopens.get-directories");
    let get_dirs = instance
        .get_func(&mut store, get_dirs_ix)
        .expect("get get-directories func");
    let mut out = vec![Val::Bool(false)];
    get_dirs
        .call_async(&mut store, &[], &mut out)
        .await
        .expect("call get-directories");

    let items = match &out[0] {
        Val::List(v) => v,
        other => panic!("expected List, got {other:?}"),
    };
    assert_eq!(
        items.len(),
        1,
        "expected 1 preopen, got {}",
        items.len()
    );
    // Each item is a (descriptor, string) tuple.
    let name = match &items[0] {
        Val::Tuple(t) => match &t[1] {
            Val::String(s) => s.as_str(),
            other => panic!("expected String at tuple[1], got {other:?}"),
        },
        other => panic!("expected Tuple, got {other:?}"),
    };
    assert_eq!(name, "/preopen", "preopen name must round-trip");
}

#[tokio::test(flavor = "multi_thread")]
async fn wasi_p3_clocks_cm_links_and_instantiates() {
    let path = clocks_cm_path();
    if !path.exists() {
        eprintln!(
            "SKIP wasi_p3_clocks_cm_links_and_instantiates: \
             {} not found. Build via:\n  \
             cd ../wasi-rs && just build-wasip3-cm clocks",
            path.display()
        );
        return;
    }

    let engine = make_engine();
    let component = Component::from_file(&engine, &path)
        .expect("load wasi_p3_clocks_cm.component.wasm");
    // clocks-cm imports wasip2:host/primitives AND timers (async
    // sleep-until surface backs `subscribe-instant`).
    let linker = wire_wasip3_imports(&engine, true);
    let mut store = Store::new(&engine, HostState::new());

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate wasi-p3-clocks-cm on native wasmtime");

    // End-to-end: call monotonic-clock.now twice and assert
    // non-decreasing. Round-trips through wit-bindgen canonical-ABI
    // lift/lower AND the guest's wasip2_host.clock_monotonic_now_ns
    // import → our native Host::clock_monotonic_now_ns impl.
    let mono_iface = instance
        .get_export_index(&mut store, None, "wasi:clocks/monotonic-clock@0.3.0")
        .expect("wasi:clocks/monotonic-clock@0.3.0 export must be present");
    let now_ix = instance
        .get_export_index(&mut store, Some(&mono_iface), "now")
        .expect("find monotonic-clock.now");
    let now = instance
        .get_func(&mut store, now_ix)
        .expect("get now func");
    let mut out = vec![Val::U64(0)];
    now.call_async(&mut store, &[], &mut out)
        .await
        .expect("call monotonic-clock.now");
    let a = match &out[0] {
        Val::U64(v) => *v,
        other => panic!("expected U64 from now(), got {other:?}"),
    };
    now.call_async(&mut store, &[], &mut out)
        .await
        .expect("call monotonic-clock.now again");
    let b = match &out[0] {
        Val::U64(v) => *v,
        other => panic!("expected U64 from now(), got {other:?}"),
    };
    assert!(
        b >= a,
        "monotonic-clock.now must be non-decreasing: a={a} b={b}"
    );

    let _ = instance
        .get_export_index(&mut store, None, "wasi:clocks/system-clock@0.3.0")
        .expect("wasi:clocks/system-clock@0.3.0 export must be present");
}

#[tokio::test(flavor = "multi_thread")]
async fn wasi_p3_random_cm_links_and_instantiates() {
    let path = random_cm_path();
    if !path.exists() {
        eprintln!(
            "SKIP wasi_p3_random_cm_links_and_instantiates: \
             {} not found. Build via:\n  \
             cd ../wasi-rs && just build-wasip3-cm random",
            path.display()
        );
        return;
    }

    let engine = make_engine();
    let component = Component::from_file(&engine, &path)
        .expect("load wasi_p3_random_cm.component.wasm");
    // random-cm imports only wasip2:host/primitives.
    let linker = wire_wasip3_imports(&engine, false);
    let mut store = Store::new(&engine, HostState::new());

    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate wasi-p3-random-cm on native wasmtime");

    // End-to-end: call get-random-u64. Round-trips through the guest's
    // wasip2_host.random_get_bytes import → our native Host impl
    // (which fills 8 bytes via getrandom). u64 chosen over
    // get-random-bytes for simpler value marshalling (no list<u8>
    // decode).
    let random_iface = instance
        .get_export_index(&mut store, None, "wasi:random/random@0.3.0")
        .expect("wasi:random/random@0.3.0 export must be present");
    let get_u64_ix = instance
        .get_export_index(&mut store, Some(&random_iface), "get-random-u64")
        .expect("find random.get-random-u64");
    let get_u64 = instance
        .get_func(&mut store, get_u64_ix)
        .expect("get get-random-u64 func");
    // Collect several samples; even bad RNGs produce non-zero often
    // enough that "all zero across N calls" is essentially impossible.
    let mut samples: Vec<u64> = Vec::new();
    for _ in 0..4 {
        let mut out = vec![Val::U64(0)];
        get_u64
            .call_async(&mut store, &[], &mut out)
            .await
            .expect("call random.get-random-u64");
        match out[0] {
            Val::U64(v) => samples.push(v),
            ref other => panic!("expected U64, got {other:?}"),
        }
    }
    assert!(
        samples.iter().any(|s| *s != 0),
        "get-random-u64 returned all-zero across {} samples: {samples:?}",
        samples.len()
    );
    // High probability that two consecutive samples differ; catches a
    // constant-response stub if one were ever introduced.
    assert!(
        samples.windows(2).any(|w| w[0] != w[1]),
        "get-random-u64 returned the same value {} times: {samples:?}",
        samples.len()
    );
}
