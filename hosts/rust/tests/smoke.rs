//! End-to-end smoke test analog of `hosts/js/test/smoke.test.mjs`.
//! Loads `wasmcm_runtime_guest.wasm` via the Rust host, then calls
//! `wasmcm_parse_v2` on the 06-record fixture component's bytes.

use std::path::PathBuf;

use wasmcm_host::HostedLinker;
use wasmtime::TypedFunc;

fn workspace_root() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // hosts/
    p.pop(); // <workspace>
    p
}

fn runtime_guest_path() -> PathBuf {
    workspace_root().join("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm")
}

fn fixture_component_path() -> PathBuf {
    workspace_root().join("tests/fixtures/06-record/component.wasm")
}

#[test]
fn smoke_boot_sequence_load_and_parse() {
    let rt_path = runtime_guest_path();
    let cmp_path = fixture_component_path();
    if !rt_path.exists() {
        eprintln!(
            "SKIP: runtime-guest not built at {}. Run `cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release`.",
            rt_path.display()
        );
        return;
    }
    if !cmp_path.exists() {
        eprintln!(
            "SKIP: 06-record fixture missing at {}.",
            cmp_path.display()
        );
        return;
    }
    let runtime_bytes = std::fs::read(&rt_path).expect("read runtime-guest wasm");
    let component_bytes = std::fs::read(&cmp_path).expect("read component fixture");

    let mut hosted = HostedLinker::new().expect("host + linker");
    let instance = hosted
        .instantiate_runtime_guest(&runtime_bytes)
        .expect("instantiate runtime-guest");

    let store = &mut hosted.store;
    let need = [
        "wasmcm_parse_v2",
        "wasmcm_instantiate_v2",
        "wasmcm_call_export_v2",
        "wasmcm_alloc",
        "wasmcm_free",
        "wasmcm_abi_version",
        "memory",
    ];
    for name in need {
        assert!(
            instance.get_export(&mut *store, name).is_some(),
            "runtime-guest missing export: {name}",
        );
    }

    let memory = instance.get_memory(&mut *store, "memory").expect("memory");
    let alloc: TypedFunc<(u32, u32), u32> = instance
        .get_typed_func(&mut *store, "wasmcm_alloc")
        .expect("wasmcm_alloc typed");
    let free: TypedFunc<(u32, u32), ()> = instance
        .get_typed_func(&mut *store, "wasmcm_free")
        .expect("wasmcm_free typed");
    let parse: TypedFunc<(u32, u32, u32), u32> = instance
        .get_typed_func(&mut *store, "wasmcm_parse_v2")
        .expect("wasmcm_parse_v2 typed");

    let cmp_len = u32::try_from(component_bytes.len()).expect("component fits u32");
    let cmp_ptr = alloc.call(&mut *store, (cmp_len, 1)).expect("alloc cmp buf");
    assert!(cmp_ptr > 0, "cmp alloc returned zero");
    memory
        .write(&mut *store, cmp_ptr as usize, &component_bytes)
        .expect("write component bytes");

    let err_ptr = alloc.call(&mut *store, (16, 4)).expect("alloc err slot");
    assert!(err_ptr > 0, "err alloc returned zero");

    let handle = parse
        .call(&mut *store, (cmp_ptr, cmp_len, err_ptr))
        .expect("parse call succeeded");
    if handle == 0 {
        let mut buf = [0u8; 4];
        let _ = memory.read(&mut *store, err_ptr as usize, &mut buf);
        let err_tag = u32::from_le_bytes(buf);
        panic!("wasmcm_parse_v2 returned 0 with errTag={err_tag}");
    }

    let _ = free.call(&mut *store, (err_ptr, 16));
}
