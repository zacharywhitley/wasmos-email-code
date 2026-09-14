//! Unit tests for the host-side primitives — analogous to
//! `hosts/js/test/host-primitives.test.mjs` adapted for Rust.

use wasmcm_host::{
    install_primitives, HandleTable, HostState, ProviderMemoryContext, StringEncoding,
    HOST_ERR_INVALID, HOST_ERR_INVALID_HANDLE, HOST_ERR_MALFORMED, HOST_ERR_TRAP,
    HOST_ERR_UNSUPPORTED, HOST_OK, HOST_VT_EXTERNREF, HOST_VT_F32, HOST_VT_F64, HOST_VT_FUNCREF,
    HOST_VT_I32, HOST_VT_I64, HOST_VT_V128, KNOWN_HOST_IMPORTS, NULL_HANDLE,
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

// -----------------------------------------------------------------------------
// Holdout-3.5 memory-mode (wasm-cm@9c2d606).
//
// The four tests below exercise the Rust host-side mirror of the guest-side
// `RuntimeState::attach_host_provider_memory` semantics. Names mirror the
// guest-side test names cited in the wasm-cm@9c2d606 commit body so a search
// across the two crates finds both sides.
// -----------------------------------------------------------------------------

fn ctx(memory: u64, realloc: u64, string_encoding: StringEncoding) -> ProviderMemoryContext {
    ProviderMemoryContext {
        memory,
        realloc,
        string_encoding,
    }
}

#[test]
fn provider_registration_stores_none_memory_by_default() {
    let engine = Engine::default();
    let state = HostState::new(engine);
    let h = state.register_provider("wasip2:host/primitives@0.1.0", 7);
    let entry = state.providers.get(h).expect("provider entry live");
    assert_eq!(entry.interface_name, "wasip2:host/primitives@0.1.0");
    assert_eq!(entry.num_funcs, 7);
    assert!(
        entry.memory.is_none(),
        "pre-Holdout-3.5 backwards-compat: fresh providers carry memory: None",
    );
}

#[test]
fn attach_memory_populates_provider_slot() {
    let engine = Engine::default();
    let state = HostState::new(engine);
    let h = state.register_provider("wasi:cli/environment@0.2.0", 3);
    let attached =
        state.attach_provider_memory(h, ctx(0xDEAD_BEEF, 0x1234_5678, StringEncoding::Utf8));
    assert!(
        attached,
        "attach_provider_memory returns true on a live handle"
    );
    let entry = state.providers.get(h).expect("provider entry still live");
    let mem_ctx = entry.memory.expect("memory slot now populated");
    assert_eq!(mem_ctx.memory, 0xDEAD_BEEF);
    assert_eq!(mem_ctx.realloc, 0x1234_5678);
    assert_eq!(mem_ctx.string_encoding, StringEncoding::Utf8);
}

#[test]
fn attach_memory_on_unknown_handle_returns_appropriate_error() {
    // Matches the guest-side `attach_memory_on_unknown_handle_returns_false`
    // semantics — a false return is the "appropriate error" surfaced through
    // the WIT handler's `err(invalid-handle)` branch on the wire.
    let engine = Engine::default();
    let state = HostState::new(engine);
    let unknown_handle: u64 = 42;
    let attached = state.attach_provider_memory(unknown_handle, ctx(1, 2, StringEncoding::Utf16));
    assert!(!attached, "attach on an unknown handle returns false");
    // Registering a real provider and then freeing it must also surface
    // false (freed slot behaves identically to a never-live one).
    let h = state.register_provider("x", 0);
    state.providers.remove(h);
    assert!(!state.attach_provider_memory(h, ctx(1, 2, StringEncoding::Utf16)));
    // Null handle rejected too.
    assert!(!state.attach_provider_memory(NULL_HANDLE, ctx(1, 2, StringEncoding::Utf16)));
}

#[test]
fn attach_memory_can_be_called_multiple_times_replacing_context() {
    // Matches the guest-side `attach_memory_replaces_prior_context`
    // semantics on `RuntimeState::attach_host_provider_memory`.
    let engine = Engine::default();
    let state = HostState::new(engine);
    let h = state.register_provider("wasi:filesystem/types@0.2.0", 12);
    assert!(state.attach_provider_memory(h, ctx(1, 2, StringEncoding::Utf8)));
    assert!(state.attach_provider_memory(h, ctx(9_999, 10_000, StringEncoding::Latin1OrUtf16)));
    let entry = state.providers.get(h).expect("still live");
    let mem_ctx = entry.memory.expect("memory slot still populated");
    assert_eq!(mem_ctx.memory, 9_999, "second attach replaced first");
    assert_eq!(mem_ctx.realloc, 10_000);
    assert_eq!(mem_ctx.string_encoding, StringEncoding::Latin1OrUtf16);
}

#[test]
fn providers_table_is_disjoint_from_pre_holdout_state() {
    // Backwards-compat: a HostState with no providers registered
    // behaves identically to one before the Holdout-3.5 landing —
    // every downstream primitive that inspects it treats absence as
    // "no memory-mode context".
    let engine = Engine::default();
    let state = HostState::new(engine);
    assert_eq!(state.providers.live_count(), 0);
    // Instantiating other tables still works; providers is orthogonal.
    let mut linker: Linker<HostState> = Linker::new(&state.engine);
    install_primitives(&mut linker).expect("install still succeeds");
}
