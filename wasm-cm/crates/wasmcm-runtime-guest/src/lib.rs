//! WasmCM runtime, packaged as a `cdylib` for `wasm32-unknown-unknown`.
//!
//! This crate is the guest half of the WasmCM story: the portable
//! runtime ([`wasmcm_runtime`], [`wasmcm_parser`], [`wasmcm_validator`],
//! [`wasmcm_canonical`], [`wasmcm_host_api`]) compiled into a single
//! `.wasm` module a host loader can drop into any core-Wasm engine.
//!
//! Two contracts sit at the module boundary:
//!
//! 1. **Guest exports (`wasmcm_*`).** Any embedder — Endive, WAMR,
//!    Wasmtime, V8, WebAssembly.sh, ... — calls into the runtime via
//!    these functions to parse components, instantiate them, and drive
//!    exports. See [`exports`]. The dispatcher-frame v1 wire format
//!    (`docs/dispatcher-frame.md`) is honoured for the
//!    `wasmcm_alloc` / `wasmcm_free` / `wasmcm_dispatch` trio.
//! 2. **Host imports (`env::host_*`).** The runtime calls back out
//!    through the [`wasmcm:host/core-engine`](../../../wit/core-engine.wit)
//!    interface. Each embedder implements those primitives in its own
//!    host language (Java for Endive; Rust for wasmtime; ...). See
//!    [`host_imports`].
//!
//! The glue between them is [`host_engine::HostEngineWasm`], a
//! [`wasmcm_host_api::HostEngine`] implementation whose method bodies
//! turn into calls to the extern imports declared in [`host_imports`].
//! Once wired, [`wasmcm_runtime::Runtime`] runs unchanged: it does not
//! know anything about the C ABI, only that it has a `HostEngine`.
//!
//! # Building
//!
//! ```sh
//! cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release
//! ```
//!
//! Artifact:
//! `target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`.
//!
//! # Onboarding a new core engine
//!
//! See `docs/engine-onboarding.md`.
//!
//! # `no_std`
//!
//! Compiles under `#![no_std]` with `extern crate alloc`. Ships its
//! own dispatch-scratch stack ([`allocator`]) but delegates the
//! global allocator and panic handler to whatever the crate graph
//! already supplies — `thiserror` transitively brings a tiny `std`
//! slice on `wasm32-unknown-unknown` which is enough for both. That
//! transitive `std` is the reason this crate does NOT set its own
//! `#[global_allocator]` or `#[panic_handler]`: doing so races the
//! lang items `std` also defines and fails to link with
//! `error[E0152]: found duplicate lang item`.
//!
//! When a future milestone drops `thiserror` for a hand-rolled
//! `core::error::Error` shim, restore the `#[global_allocator]` +
//! `#[panic_handler]` blocks the git history at the commit that adds
//! this crate.
//!
//! The workspace-level `unsafe_code = "deny"` lint is overridden in
//! this crate's manifest — the C ABI boundary needs `unsafe`
//! everywhere by construction.

#![no_std]
#![cfg_attr(target_arch = "wasm32", allow(clippy::missing_panics_doc))]

extern crate alloc;

pub mod allocator;
// Codec moved to the standalone `wasmcm-value-codec` crate (2026-09-06)
// so native embedders (adapter-wasmtime, compose-dynlink-adapter,
// other wasmos runtime guests) can lift/lower structured values
// through the wasmos:runtime `v-canonical` channel using the same
// wire format the runtime-guest consumes at export dispatch time.
// Re-exported at the old path for consumers already importing
// `wasmcm_runtime_guest::codec`.
pub use wasmcm_value_codec::codec;
pub mod diag;
pub mod dispatch;
pub mod drop_safe;
pub mod exports;
pub mod host_engine;
pub mod host_func_registry;
pub mod host_imports;
pub mod precompiled_registry;
pub mod runtime_state;
// ADR-008 §Decision — wit-bindgen guest-role scaffold exporting the
// `wasmos:host/embedder@0.1.0` WIT world alongside the raw externs.
// Additive; the raw externs stay unchanged for existing embedders.
pub mod wit_bindings;

// Re-export the runtime types the exports use.
pub use host_engine::HostEngineWasm;
pub use runtime_state::{
    ComponentHandle, HostProviderEntry, HostProviderHandle, InstanceHandleGuest, RuntimeState,
    ABI_VERSION,
};

// Wall 28f: capture panic messages into the diag panic-message buffer
// before the abort. Under `panic = "abort"` (Cargo.toml L122) a Rust
// panic drops straight to a wasm `unreachable`, so the caller sees
// only the opaque trap with no way to distinguish "runtime interpreter
// hit an `unreachable!()` on this specific export" from any other trap.
//
// The crate is `#![no_std]` but transitively pulls std (via thiserror),
// so `#[panic_handler]` collides with std's lang item (comment in the
// file preamble). Instead we use std::panic::set_hook — that lives on
// TOP of the existing panic machinery and is invoked BEFORE the abort
// under `panic = "abort"`. Guarantees the hook fires and records the
// message + file:line into a module-local buffer that JS reads via
// `wasmcm_diag_last_panic_message`.
//
// Installed lazily on first `wasmcm_alloc` / `wasmcm_call_export_v2`
// entry via [`crate::diag::ensure_panic_hook_installed`] so callers
// don't have to remember to opt in. Guarded by a static bool.
extern crate std;
use std::sync::Once;

static PANIC_HOOK_INSTALLED: Once = Once::new();

/// Install the panic hook. Idempotent.
pub fn install_panic_hook() {
    PANIC_HOOK_INSTALLED.call_once(|| {
        std::panic::set_hook(std::boxed::Box::new(|info| {
            use core::fmt::Write;
            // Fixed 512-byte stack buffer — no allocation on the panic
            // path, so an OOM-triggered panic still records.
            struct StackFmt {
                buf: [u8; 512],
                used: usize,
            }
            impl Write for StackFmt {
                fn write_str(&mut self, s: &str) -> core::fmt::Result {
                    let bytes = s.as_bytes();
                    let room = self.buf.len().saturating_sub(self.used);
                    let n = core::cmp::min(bytes.len(), room);
                    self.buf[self.used..self.used + n].copy_from_slice(&bytes[..n]);
                    self.used += n;
                    Ok(())
                }
            }
            let mut fmt = StackFmt {
                buf: [0; 512],
                used: 0,
            };
            if let Some(loc) = info.location() {
                let _ = write!(&mut fmt, "{}:{}: ", loc.file(), loc.line());
            }
            // PanicHookInfo::payload() → &dyn Any. Common payloads are
            // &str (from `panic!("literal")`) or String (from `panic!("{}",
            // fmt)`). Anything else falls back to "<non-string payload>".
            let payload = info.payload();
            if let Some(s) = payload.downcast_ref::<&str>() {
                let _ = fmt.write_str(s);
            } else if let Some(s) = payload.downcast_ref::<std::string::String>() {
                let _ = fmt.write_str(s);
            } else {
                let _ = fmt.write_str("<non-string payload>");
            }
            // SAFETY: single-threaded wasm; the diag module owns the static.
            unsafe {
                let s = core::str::from_utf8_unchecked(&fmt.buf[..fmt.used]);
                crate::diag::record_panic_message(s);
                crate::diag::record(crate::diag::op::PANIC_HOOK, fmt.used as u64, 0);
            }
        }));
    });
}
