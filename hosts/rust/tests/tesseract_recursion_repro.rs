//! Regression test for the tesseract-browser cross-scope walker
//! false-positive (ADR-0026 F.6, DuckLink 2026-08-10).
//!
//! **Before the fix (commit 7000309):** loading the tesseract-browser
//! component through the wasm-compiled runtime-guest driven under
//! wasmtime failed at `wasmcm_instantiate_with_imports_v2` with:
//!
//! ```text
//!   unsupported feature at this milestone: recursive value type at
//!   TypeIdx(1) — the marshal walker re-entered the same type on a
//!   single resolution chain; cross-scope projection may have
//!   substituted an outer Ref that loops back to itself
//! ```
//!
//! The trip point was `inline_source_local_ref_in_val` in
//! `crates/wasmcm-runtime/src/lib.rs` refusing to lift an
//! `Alias::InstanceExport { sort: Type }` source-local Ref pointing at
//! an aggregate `TypeDef::Defined` (Record / Variant / Enum / Flags /
//! Tuple). The refusal caused `resolve_local_or_outer` to fall through
//! to a scope-confused re-walk that numerically re-visited the
//! projected slot and the cycle-guard tripped.
//!
//! **Post-fix:** aggregates land in a per-Component synthetic-type
//! sidecar via `Component::mint_synthetic`; the resolver checks
//! `TypeIdx::is_synthetic()` first and hands back the stored body as
//! `Cow::Owned`. The walker no longer re-enters the same slot on a
//! single resolution chain — instantiation reaches the constructor.
//!
//! This test drives the same wasm bytes the browser loads through the
//! same `wasmcm_instantiate_with_imports_v2` C-ABI entry-point the
//! browser calls (loader.mjs `#instantiateWithImportsSync`). A regression
//! on the fix surfaces here as the exact recursion diagnostic string.
//!
//! The test SKIPs if either the runtime-guest wasm hasn't been built or
//! the tesseract-browser.wasm dist blob isn't present at
//! `$HOME/git/tesseract-wasm/dist/tesseract-browser.wasm` (override via
//! `TESSERACT_BROWSER_WASM=/path/to/component.wasm`).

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

fn tesseract_browser_path() -> PathBuf {
    if let Ok(p) = std::env::var("TESSERACT_BROWSER_WASM") {
        return PathBuf::from(p);
    }
    let home = std::env::var("HOME").expect("HOME set");
    PathBuf::from(home).join("git/tesseract-wasm/dist/tesseract-browser.wasm")
}

// Exact interface names + funcCounts wit-js-bindgen emits for
// tesseract-browser's world; kept in sync with
// ~/git/tesseract-wasm/web-demo/src/generated/tesseract-browser.runtime-guest.mjs.
const IMPORTS: &[(&str, u32)] = &[
    ("browser:crypto/random@0.1.0", 5),
    ("browser:time/monotonic@0.2.0", 2),
    ("browser:time/wall@0.2.0", 2),
    ("browser:fetch/fetch@0.2.0", 3),
    ("browser:process/args@0.1.0", 2),
    ("browser:process/env@0.1.0", 2),
    ("browser:process/exit@0.1.0", 1),
    ("browser:stdio/types@0.1.0", 0),
    ("browser:stdio/stdin@0.1.0", 1),
    ("browser:stdio/stdout@0.1.0", 1),
    ("browser:stdio/stderr@0.1.0", 1),
    ("browser:filesystem/types@0.2.2", 0),
    ("browser:filesystem/preopens@0.2.2", 2),
    ("browser:filesystem/files@0.2.2", 19),
];

#[test]
fn tesseract_browser_instantiate_clears_cross_scope_walker() {
    let rt_path = runtime_guest_path();
    let comp_path = tesseract_browser_path();
    if !rt_path.exists() {
        eprintln!("SKIP: runtime-guest not built at {}", rt_path.display());
        return;
    }
    if !comp_path.exists() {
        eprintln!(
            "SKIP: tesseract-browser.wasm not found at {} — set \
             TESSERACT_BROWSER_WASM=/path/to/component.wasm to override",
            comp_path.display()
        );
        return;
    }
    let runtime_bytes = std::fs::read(&rt_path).expect("read runtime-guest wasm");
    let component_bytes = std::fs::read(&comp_path).expect("read tesseract-browser wasm");
    // Byte-6 sanity — the runtime-guest MUST be a Core Wasm module
    // (byte 6 == 0). A component (byte 6 == 1) would silently rebrand
    // this test into a component-guest smoke and mislead diagnosis.
    assert_eq!(
        runtime_bytes.get(6),
        Some(&0u8),
        "runtime-guest byte 6 = {:?}; expected 0 (core module)",
        runtime_bytes.get(6)
    );

    eprintln!(
        "runtime-guest: {} bytes; tesseract-browser: {} bytes",
        runtime_bytes.len(),
        component_bytes.len()
    );

    let mut hosted = HostedLinker::new().expect("host + linker");
    let instance = hosted
        .instantiate_runtime_guest(&runtime_bytes)
        .expect("instantiate runtime-guest wasm under wasmtime");

    let store = &mut hosted.store;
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
    let register: TypedFunc<(u32, u32, u32, u32), u32> = instance
        .get_typed_func(&mut *store, "wasmcm_register_host_provider")
        .expect("wasmcm_register_host_provider typed");
    let instantiate: TypedFunc<(u32, u32, u32, u32), u32> = instance
        .get_typed_func(&mut *store, "wasmcm_instantiate_with_imports_v2")
        .expect("wasmcm_instantiate_with_imports_v2 typed");

    // 1. Copy the component bytes into guest memory + call parse_v2.
    let cmp_len = u32::try_from(component_bytes.len()).expect("component fits u32");
    let cmp_ptr = alloc
        .call(&mut *store, (cmp_len, 1))
        .expect("alloc cmp buf");
    assert!(cmp_ptr > 0, "cmp alloc returned zero");
    memory
        .write(&mut *store, cmp_ptr as usize, &component_bytes)
        .expect("write component bytes");
    let err_ptr = alloc.call(&mut *store, (16, 4)).expect("alloc err slot");
    let handle = parse
        .call(&mut *store, (cmp_ptr, cmp_len, err_ptr))
        .expect("wasmcm_parse_v2 call trap-free");
    if handle == 0 {
        panic!(
            "wasmcm_parse_v2 failed: {}",
            read_err_slot(&memory, &mut *store, err_ptr)
        );
    }
    let _ = free.call(&mut *store, (cmp_ptr, cmp_len));

    // 2. Register 14 host providers by name; keep their handles for the
    //    imports frame.
    let mut provider_handles: Vec<(String, u32)> = Vec::with_capacity(IMPORTS.len());
    for (name, num_funcs) in IMPORTS {
        let name_len = u32::try_from(name.len()).expect("name fits u32");
        let name_ptr = alloc.call(&mut *store, (name_len, 1)).expect("alloc name");
        memory
            .write(&mut *store, name_ptr as usize, name.as_bytes())
            .expect("write name");
        let handle = register
            .call(&mut *store, (name_ptr, name_len, *num_funcs, err_ptr))
            .expect("register call");
        if handle == 0 {
            panic!(
                "wasmcm_register_host_provider({name}) failed: {}",
                read_err_slot(&memory, &mut *store, err_ptr)
            );
        }
        provider_handles.push(((*name).to_string(), handle));
    }

    // 3. Build the imports frame (u32 count + rows of (name_ptr,
    //    name_len, provider_handle) — see decode_imports_frame in
    //    crates/wasmcm-runtime-guest/src/exports.rs).
    let count = u32::try_from(provider_handles.len()).unwrap();
    let mut frame = Vec::<u8>::with_capacity(4 + provider_handles.len() * 12);
    frame.extend_from_slice(&count.to_le_bytes());
    let mut name_ptrs = Vec::<(u32, u32)>::with_capacity(provider_handles.len());
    for (name, _handle) in &provider_handles {
        let name_len = u32::try_from(name.len()).unwrap();
        let name_ptr = alloc
            .call(&mut *store, (name_len, 1))
            .expect("alloc row name");
        memory
            .write(&mut *store, name_ptr as usize, name.as_bytes())
            .expect("write row name");
        name_ptrs.push((name_ptr, name_len));
    }
    for ((name_ptr, name_len), (_name, handle)) in name_ptrs.iter().zip(&provider_handles) {
        frame.extend_from_slice(&name_ptr.to_le_bytes());
        frame.extend_from_slice(&name_len.to_le_bytes());
        frame.extend_from_slice(&handle.to_le_bytes());
    }
    let frame_len = u32::try_from(frame.len()).unwrap();
    let frame_ptr = alloc
        .call(&mut *store, (frame_len, 4))
        .expect("alloc frame");
    memory
        .write(&mut *store, frame_ptr as usize, &frame)
        .expect("write frame");

    // 4. Instantiate. Zero the err slot first (mirroring the JS
    //    loader's `new Uint8Array(...).fill(0)` before every call).
    memory
        .write(&mut *store, err_ptr as usize, &[0u8; 16])
        .expect("zero err slot");
    //
    // On the pre-fix state the runtime returns 0 with err msg
    // "recursive value type at TypeIdx(N)". Post-fix (commit 7000309),
    // the walker no longer trips: instantiation proceeds through
    // synthesis of every canon-lower trampoline and enters
    // `_initialize` on the component's core module, which calls into
    // the very first browser:* provider host callback. Our register
    // step above stored ZERO real routers, so the guest side traps
    // when it tries to dispatch through the empty router table — a
    // trap that surfaces here as a wasmtime error, NOT as a runtime
    // recursion refusal.
    //
    // We assert on the negative: the specific "recursive value type"
    // diagnostic MUST NOT appear. Any other outcome (handle > 0,
    // wasm trap on a host callback dispatch, etc.) is acceptable —
    // the fix's contract is "walker clears cross-scope projection",
    // not "host callbacks are wired".
    let inst_res = instantiate.call(&mut *store, (handle, frame_ptr, frame_len, err_ptr));
    match inst_res {
        Ok(inst_handle) => {
            let err_msg = read_err_slot(&memory, &mut *store, err_ptr);
            println!(
                "instantiate_with_imports_v2 returned handle={inst_handle}; err_slot=[{err_msg}]"
            );
            if inst_handle == 0 {
                assert!(
                    !err_msg.contains("recursive value type"),
                    "REGRESSION: the ADR-0026 F.6 marshal fix regressed — the walker \
                     tripped its cross-scope cycle-guard on the tesseract-browser \
                     component again. err_slot: {err_msg}"
                );
            }
        }
        Err(trap) => {
            // Non-recursion traps (e.g. our stub dispatchers refusing
            // to satisfy a host callback the constructor invokes) are
            // acceptable — they mean the walker cleared and the guest
            // entered constructor code.
            let msg = format!("{trap}");
            assert!(
                !msg.contains("recursive value type"),
                "REGRESSION: recursion refusal escaped as a wasm trap: {msg}"
            );
            println!("instantiate reached constructor before trapping (expected): {msg}");
        }
    }
}

/// Decode the 16-byte err slot the runtime-guest writes:
/// (u32 tag) (u32 msg_len) (u32 msg_ptr) (u32 trap_sub) — see
/// `write_err` in `crates/wasmcm-runtime-guest/src/exports.rs`.
fn read_err_slot(
    memory: &wasmtime::Memory,
    store: &mut wasmtime::Store<wasmcm_host::HostState>,
    err_ptr: u32,
) -> String {
    let mut buf = [0u8; 16];
    memory
        .read(&mut *store, err_ptr as usize, &mut buf)
        .unwrap_or_default();
    let tag = u32::from_le_bytes(buf[0..4].try_into().unwrap());
    let msg_len = u32::from_le_bytes(buf[4..8].try_into().unwrap());
    let msg_ptr = u32::from_le_bytes(buf[8..12].try_into().unwrap());
    let trap_sub = u32::from_le_bytes(buf[12..16].try_into().unwrap());
    if msg_len == 0 || msg_ptr == 0 {
        return format!("tag={tag} trap={trap_sub} (no message)");
    }
    let mut msg = vec![0u8; msg_len as usize];
    memory
        .read(&mut *store, msg_ptr as usize, &mut msg)
        .unwrap_or_default();
    let s = String::from_utf8_lossy(&msg).into_owned();
    format!("tag={tag} trap={trap_sub} msg={s}")
}
