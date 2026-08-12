//! ADR-0026 §F.6e step 3 (2026-08-12) — integration smoke for
//! [`wasmos_runtime::grants_introspect_provider::register`].
//!
//! Doesn't exercise the runtime-guest actually invoking the
//! callback (that needs a workload component that imports
//! grants-introspect; F.6e step 5). This smoke drives the
//! registration API against the real runtime-guest fixture +
//! observes that:
//!
//! 1. `register` returns a non-zero provider handle.
//! 2. Both `list-grants` (func_idx 0) and `has-grant` (func_idx 1)
//!    callbacks land in the shared registry (via `RuntimeGuest::
//!    __callbacks()` accessor).
//! 3. Invoking the callbacks manually with synthetic args-frames
//!    produces well-formed result-frames the runtime-guest codec
//!    would decode cleanly.
//!
//! # Fixture requirement
//!
//! `runtime-guest.wasm` must exist. `#[ignore]`-gated because it's
//! a workspace-built artefact.

#![allow(deprecated)]

use wasmcm_cm_host::component_runtime::RuntimeGuest;
use wasmos_runtime::grants_introspect::GuestGrant;
use wasmos_runtime::grants_introspect_provider;

fn runtime_guest_path() -> std::path::PathBuf {
    std::path::PathBuf::from("/Users/zacharywhitley/git/wasm-cm")
        .join("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires wasmcm_runtime_guest.wasm; run `just build-runtime-guest` in wasm-cm"]
async fn f6e_step3_registration_lands_callbacks_in_shared_registry() {
    let path = runtime_guest_path();
    if !path.exists() {
        eprintln!(
            "skipping: runtime-guest.wasm not present at {}",
            path.display()
        );
        return;
    }
    let bytes = std::fs::read(&path).expect("read runtime-guest bytes");
    let rt = RuntimeGuest::new(&bytes).expect("construct RuntimeGuest");

    // Two grants: one with a body, one empty.
    let grants = vec![
        GuestGrant {
            name: "wasmos:host/kv".into(),
            body: b"{\"grant_id\":\"...\"}".to_vec(),
        },
        GuestGrant {
            name: "wasmos:host/timers/now".into(),
            body: Vec::new(),
        },
    ];
    let handle = grants_introspect_provider::register(&rt, grants).expect("register");
    assert!(handle.0 > 0, "handle must be non-zero; got {}", handle.0);

    // Both callbacks are visible in the shared registry.
    let callbacks = rt.__callbacks();
    assert_eq!(callbacks.len(), 2);
    let list_cb = callbacks.lookup(handle.0, 0).expect("list-grants callback");
    let has_cb = callbacks.lookup(handle.0, 1).expect("has-grant callback");

    // Invoke list-grants with empty args-frame. Result must be a
    // well-formed [count=1][TAG_LIST(13)][list_len=2] prefix.
    let list_result = list_cb(&[]).expect("list-grants must succeed");
    assert!(list_result.len() >= 16, "list result frame too short");
    let total = u32::from_le_bytes(list_result[0..4].try_into().unwrap()) as usize;
    assert_eq!(total, list_result.len(), "total_bytes header must match");
    let count = u32::from_le_bytes(list_result[4..8].try_into().unwrap());
    assert_eq!(count, 1, "one top-level value (the list)");
    let tag_list = u32::from_le_bytes(list_result[8..12].try_into().unwrap());
    assert_eq!(tag_list, 13, "TAG_LIST=13");
    let list_len = u32::from_le_bytes(list_result[12..16].try_into().unwrap());
    assert_eq!(list_len, 2, "two grant records");

    // Invoke has-grant("wasmos:host/kv") — should return true (found).
    let args_kv = make_string_arg_frame("wasmos:host/kv");
    let has_kv_result = has_cb(&args_kv).expect("has-grant kv");
    assert_eq!(has_kv_result.len(), 13); // [header][count][TAG_BOOL][1]
    assert_eq!(has_kv_result[12], 1, "found → true");

    // Invoke has-grant("nonexistent") — should return false.
    let args_none = make_string_arg_frame("cap:not-granted");
    let has_none_result = has_cb(&args_none).expect("has-grant nonexistent");
    assert_eq!(has_none_result[12], 0, "not found → false");
}

/// Build a synthetic args-frame carrying one `VString(name)`.
/// Mirrors what the runtime-guest's canon-lower trampoline would
/// send when the workload calls `has-grant(name)`.
fn make_string_arg_frame(name: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16 + name.len());
    buf.extend_from_slice(&[0u8; 4]); // total_bytes placeholder
    buf.extend_from_slice(&1u32.to_le_bytes()); // count = 1
    buf.extend_from_slice(&12u32.to_le_bytes()); // TAG_STRING
    #[allow(clippy::cast_possible_truncation)]
    buf.extend_from_slice(&(name.len() as u32).to_le_bytes());
    buf.extend_from_slice(name.as_bytes());
    #[allow(clippy::cast_possible_truncation)]
    let total = buf.len() as u32;
    buf[..4].copy_from_slice(&total.to_le_bytes());
    buf
}
