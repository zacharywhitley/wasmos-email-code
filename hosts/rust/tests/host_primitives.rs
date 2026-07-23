//! Unit tests for the host-side primitives — analogous to
//! `hosts/js/test/host-primitives.test.mjs` adapted for Rust.

use wasmcm_host::{
    install_primitives, HandleTable, HostState, HOST_ERR_INVALID, HOST_ERR_INVALID_HANDLE,
    HOST_ERR_MALFORMED, HOST_ERR_TRAP, HOST_ERR_UNSUPPORTED, HOST_OK, HOST_VT_EXTERNREF,
    HOST_VT_F32, HOST_VT_F64, HOST_VT_FUNCREF, HOST_VT_I32, HOST_VT_I64, HOST_VT_V128,
    KNOWN_HOST_IMPORTS, NULL_HANDLE,
};
use wasmtime::{Engine, Linker};

#[test]
fn handle_table_freelist_reuses_slots() {
    let t: HandleTable<u32> = HandleTable::new();
    let a = t.insert(1);
    let b = t.insert(2);
    let c = t.insert(3);
    assert_eq!((a, b, c), (1, 2, 3));
    t.remove(b);
    assert_eq!(t.insert(20), 2);
}

#[test]
fn handle_table_returns_none_for_missing_and_null() {
    let t: HandleTable<u32> = HandleTable::new();
    let h = t.insert(42);
    assert_eq!(t.get(h), Some(42));
    t.remove(h);
    assert_eq!(t.get(h), None);
    assert_eq!(t.get(999), None);
    assert_eq!(t.get(NULL_HANDLE), None);
}

#[test]
fn error_code_constants_match_wire() {
    assert_eq!(HOST_OK, 0);
    assert_eq!(HOST_ERR_MALFORMED, 1);
    assert_eq!(HOST_ERR_INVALID, 2);
    assert_eq!(HOST_VT_I32, 0);
    assert_eq!(HOST_VT_I64, 1);
    assert_eq!(HOST_VT_F32, 2);
    assert_eq!(HOST_VT_F64, 3);
    assert_eq!(HOST_VT_V128, 4);
    assert_eq!(HOST_VT_FUNCREF, 5);
    assert_eq!(HOST_VT_EXTERNREF, 6);
    assert!(HOST_ERR_INVALID_HANDLE > HOST_ERR_TRAP);
    assert!(HOST_ERR_UNSUPPORTED > HOST_ERR_TRAP);
}

#[test]
fn known_host_imports_shape() {
    assert!(KNOWN_HOST_IMPORTS.len() >= 45);
    for name in KNOWN_HOST_IMPORTS {
        assert!(
            name.starts_with("host_") || name.starts_with("wasmcm_"),
            "malformed entry: {name}",
        );
    }
    let mut sorted: Vec<&&str> = KNOWN_HOST_IMPORTS.iter().collect();
    sorted.sort();
    for pair in sorted.windows(2) {
        assert_ne!(pair[0], pair[1], "duplicate: {}", pair[0]);
    }
}

#[test]
fn install_primitives_on_linker_succeeds() {
    let engine = Engine::default();
    let mut linker: Linker<HostState> = Linker::new(&engine);
    install_primitives(&mut linker).expect("install host imports");
}
