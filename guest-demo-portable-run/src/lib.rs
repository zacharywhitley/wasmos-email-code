//! Minimal portable guest. Uses only `tegmentum:runtime/run`.
//!
//! Doesn't hold any runtime resources. To prove the composition
//! wiring end-to-end, `run()` actually invokes `tegmentum:runtime/
//! run::exec` on an inner nested-component blob (embedded here as
//! bytes). If exec succeeds and returns an i32, we surface that
//! value; anything else falls back to a sentinel.

#[allow(warnings)]
mod bindings;

use bindings::tegmentum::runtime::run as run_iface;
use bindings::tegmentum::runtime::types::Value;

/// A trivial nested component that exports `run: func() -> s32`
/// returning 42. Precompiled to bytes at build time (the smallest
/// component-model form). Embedded here so this guest is
/// self-contained.
///
/// Regenerate with:
///   wat2wasm nested.wat -o nested.wasm && xxd -i nested.wasm
///
/// See tests/nested.wat for the source. The MVP embeds a placeholder;
/// swap in a real prebuilt component when you have one.
const NESTED_COMPONENT: &[u8] = include_bytes!("../nested.wasm");

struct Component;

impl bindings::Guest for Component {
    fn run() -> i32 {
        // Actually call the portable exec. No caps needed — the nested
        // component is pure computation.
        match run_iface::exec(NESTED_COMPONENT, &[]) {
            Ok(Value::VI32(n)) => n,
            Ok(_) => -1,
            Err(_) => -2,
        }
    }
}

bindings::export!(Component with_types_in bindings);
