//! End-to-end scaffold for `wasmos:runtime/component-model.instance.
//! invoke-async` (docs/wasip3-plan.md §4 acceptance).
//!
//! Sibling of `e2e_nested_cm.rs`. That test drives a nested-CM guest
//! through the sync `instance.invoke` path; this file lands the async
//! sibling once its full stack is unblocked.
//!
//! ## Status: SCAFFOLD, tests `#[ignore]`
//!
//! The invoke-async WIT primitive lives on the adapter today (verify
//! with `wasm-tools component wit target/wasm32-unknown-unknown/debug/
//! adapter_wasmtime.wasm | grep invoke-async` — the method is
//! exported by `wasmos:runtime/component-model.instance`). The
//! adapter body delegates to sync `invoke`, which routes through
//! `wasmtime::component::Func::call_async` under the runtime-host
//! world's `bindgen!` `async` config — so the wasmos native host
//! thread doesn't block regardless.
//!
//! What's missing for an actual `#[test]` body:
//!
//! 1. A `guest-demo-nested-cm-async` fixture crate that calls
//!    `Instance::invoke_async` on an inner component instead of
//!    the sync `Instance::invoke`. Same shape as
//!    `examples/guest-demo-nested-cm/` but with the async guest
//!    binding.
//!
//! 2. A composed fixture wasm — same two-step `wac plug` recipe as
//!    `e2e_nested_cm.rs` uses, targeting the async guest.
//!
//! 3. When *guest-observable* CM async ships (blocked on both the
//!    wit-bindgen / wasm-tools canonical-ABI async-method encoding
//!    convergence AND on a wasmtime API primitive that lets a Host
//!    trait impl `.await` a nested `Func::call_async(&mut store)` —
//!    see `docs/wasip3-plan.md` §7 for both roadmaps), this test
//!    exercises actual guest-side concurrency (multiple outstanding
//!    subtasks per adapter instance).
//!
//! Landing this scaffold now so the follow-up work has a natural
//! landing spot, and so the ignore attribute reads as "waiting for
//! upstream" rather than "not yet designed."

#[test]
#[ignore = "invoke-async fixture + guest-observable CM async are blocked on \
    (1) a guest fixture calling Instance::invoke_async, \
    (2) wit-bindgen/wasm-tools convergence on canonical-ABI-legal async-method \
    encoding, and (3) a wasmtime API primitive for nested Func::call_async \
    inside a Host trait impl (see wasip3-plan.md §7)."]
fn e2e_nested_component_via_invoke_async() {
    // Placeholder — flesh out following the shape of
    // `e2e_nested_cm.rs::e2e_nested_component_via_adapter_wasm_cm`
    // once the guest fixture + composed fixture ship.
    unreachable!("scaffold — see file docstring");
}

/// Static shape check: the compiled adapter-wasmtime.wasm exposes
/// `invoke-async` on `wasmos:runtime/component-model.instance` at the
/// WIT surface. Runs whenever the adapter has been built by
/// `cargo component build -p adapter-wasmtime`; skips cleanly when
/// the artefact isn't present (matches the pattern
/// `e2e_nested_cm.rs` uses for its composed fixture).
///
/// Not `#[ignore]`d — this is a genuine assertion about the shipped
/// WIT surface, independent of the guest-observable async work.
#[test]
fn adapter_wasmtime_exposes_invoke_async_at_wit_surface() {
    let candidates = [
        "target/wasm32-unknown-unknown/wasm-release/adapter_wasmtime.wasm",
        "target/wasm32-unknown-unknown/debug/adapter_wasmtime.wasm",
    ];
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let artefact = candidates
        .iter()
        .map(|p| manifest_dir.join(p))
        .find(|p| p.exists());
    let Some(artefact) = artefact else {
        eprintln!(
            "skipping: no adapter_wasmtime.wasm under target/. \
             Run `cargo component build -p adapter-wasmtime` first."
        );
        return;
    };

    let output = std::process::Command::new("wasm-tools")
        .arg("component")
        .arg("wit")
        .arg(&artefact)
        .output()
        .expect(
            "wasm-tools on PATH — install from \
                 https://github.com/bytecodealliance/wasm-tools",
        );

    assert!(
        output.status.success(),
        "wasm-tools component wit failed on {}:\n{}",
        artefact.display(),
        String::from_utf8_lossy(&output.stderr)
    );

    let wit_text = String::from_utf8(output.stdout).expect("wasm-tools output is UTF-8");
    assert!(
        wit_text.contains("invoke-async: func("),
        "expected `invoke-async` on wasmos:runtime/component-model.instance in \
         adapter-wasmtime's WIT surface — did the WIT edit revert unintentionally? \
         Component WIT extract was:\n{wit_text}"
    );
}
