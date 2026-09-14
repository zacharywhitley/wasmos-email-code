//! Non-functional linker bindings — trap-on-call raw-extern shims and
//! the always-error WIT-wire host-call handler.
//!
//! Split out of `primitives.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` rec #6
//! (reorganize, don't delete). Extracting the stubs keeps
//! `primitives.rs` readable as the *functional* wire and lets a fresh
//! reader see the stub surface as a single, named module.
//!
//! # What lives here
//!
//! - [`install_raw_extern_callback_stubs`] — the three raw-extern
//!   host-provider callback shims (`env.host_create_host_func`,
//!   `env.host_create_host_func_suspending`,
//!   `env.host_instantiate_with_imports`). These trap with
//!   `HOST_ERR_UNSUPPORTED`; consumers that need real host-callback
//!   dispatch shadow them with `hosts/rust-cm::CmHostedLinker`
//!   (`install_host_provider_dispatcher`).
//! - [`install_wit_embedder_callbacks`] — the WIT-wire dual
//!   `wasmos:host/embedder-callbacks@0.1.0::host-call` handler. Also
//!   an always-error stub; the CmHostedLinker shadow provides the
//!   real body.
//!
//! # Why we still ship them
//!
//! ADR-017 + rec #5 (2026-08-15) flipped `trampoline-inline` default
//! ON so the runtime-guest calls `env.wasmcm_host_call_v2` (not
//! `host-call`) by default. Consumers using
//! `hosts/rust-cm::install_host_provider_dispatcher` shadow both
//! wires. Consumers that opt out of the fast path
//! (`default-features = false` on `wasmcm-runtime-guest`) still need
//! the WIT-wire stub so the linker resolves the import; the stub
//! surfaces `err(string)` so the trap is a clean diagnostic instead
//! of an opaque `LinkError`.
//!
//! Similarly, the raw-extern stubs let a linker resolve
//! `env.host_create_host_func*` imports even when no dispatcher is
//! wired — a naïve embedder gets `HOST_ERR_UNSUPPORTED` at first
//! host-callback mint rather than link-time failure. See ADR-017 and
//! the top-of-file NAV in `primitives.rs`.

use wasmtime::{AsContextMut, Caller, Linker};

use crate::errors::HOST_ERR_UNSUPPORTED;
use crate::primitives::{
    caller_memory, guest_cabi_realloc, write_err, WIT_EMBEDDER_CALLBACKS_MODULE,
};
use crate::HostState;

/// Install the three raw-extern host-callback stubs on `linker`.
///
/// `env.host_create_host_func` / `env.host_create_host_func_suspending`
/// / `env.host_instantiate_with_imports` — all three return 0 and
/// stamp `HOST_ERR_UNSUPPORTED` into the err-slot. Consumers that
/// need real behaviour shadow these bindings with
/// `hosts/rust-cm::install_host_provider_dispatcher`.
///
/// The `host_instantiate_with_imports` shape has a small quirk: it
/// only stamps `HOST_ERR_UNSUPPORTED` when `imports_frame_len != 0`.
/// The empty-imports case falls through with a benign 0 so the
/// runtime-guest can retry via plain `host_instantiate`.
pub(crate) fn install_raw_extern_callback_stubs(
    linker: &mut Linker<HostState>,
) -> wasmtime::Result<()> {
    // Both are stubbed: no callback dispatcher wired yet (matches JS
    // shim's scope — MVP runtime-guest never actually issues these
    // for simple parse+instantiate+call flows on components without
    // guest-supplied host functions).
    linker.func_wrap(
        "env",
        "host_create_host_func",
        |mut caller: Caller<'_, HostState>,
         _callback_id: u64,
         _ty_ptr: u32,
         _ty_len: u32,
         out_err_ptr: u32|
         -> u64 {
            if let Some(mem) = caller_memory(&mut caller) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
            }
            0
        },
    )?;
    // Wall-27b two-tier dispatch stub. wasmtime has no native
    // suspender; the suspending mint is equivalent to the sync one.
    linker.func_wrap(
        "env",
        "host_create_host_func_suspending",
        |mut caller: Caller<'_, HostState>,
         _callback_id: u64,
         _ty_ptr: u32,
         _ty_len: u32,
         out_err_ptr: u32|
         -> u64 {
            if let Some(mem) = caller_memory(&mut caller) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
            }
            0
        },
    )?;
    linker.func_wrap(
        "env",
        "host_instantiate_with_imports",
        |mut caller: Caller<'_, HostState>,
         _module_handle: u64,
         _imports_frame_ptr: u32,
         imports_frame_len: u32,
         out_err_ptr: u32|
         -> u64 {
            // If caller passes empty imports, fall through to plain
            // host_instantiate behavior. Otherwise unsupported.
            if imports_frame_len != 0 {
                if let Some(mem) = caller_memory(&mut caller) {
                    write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
                }
                return 0;
            }
            // No easy way to call host_instantiate directly from here
            // (they're both closures on the same linker); emit
            // Unsupported and rely on runtime-guest issuing plain
            // host_instantiate for the empty-imports case.
            if let Some(mem) = caller_memory(&mut caller) {
                write_err(mem, &mut caller, out_err_ptr, HOST_ERR_UNSUPPORTED, 0);
            }
            0
        },
    )?;
    Ok(())
}

/// Install the single `wasmos:host/embedder-callbacks@0.1.0::host-call`
/// handler. No dispatcher registry is wired on the Rust host today; the
/// stub surfaces `err(string)` on every call so a component-level import
/// that triggers a callback gets a clean diagnostic rather than a link
/// error. Matches the JVM lane's behaviour when
/// `hostCallbacks.get(providerHandle)` returns null.
#[allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]
pub(crate) fn install_wit_embedder_callbacks(
    linker: &mut Linker<HostState>,
) -> wasmtime::Result<()> {
    // host-call: func(provider: u32, func: u32, args: list<u8>)
    //   -> result<list<u8>, string>
    // wire: (i32 provider, i32 func, i32 args_ptr, i32 args_len, i32 ret_ptr);
    // ret area 12B — disc@0, body@4 (list ptr+len) OR string ptr+len for err.
    linker.func_wrap(
        WIT_EMBEDDER_CALLBACKS_MODULE,
        "host-call",
        |mut caller: Caller<'_, HostState>,
         provider: i32,
         _func: i32,
         _args_ptr: i32,
         _args_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let msg = format!(
                "embedder-callbacks.host-call: no HostCallbackDispatcher registered for provider_handle={provider}",
            );
            let msg_bytes = msg.as_bytes();
            let (str_ptr, str_len) = if let Some(p) =
                guest_cabi_realloc(&mut caller, u32::try_from(msg_bytes.len()).unwrap_or(0), 1)
            {
                if mem.write(caller.as_context_mut(), p as usize, msg_bytes).is_ok() {
                    (p, u32::try_from(msg_bytes.len()).unwrap_or(0))
                } else {
                    (0u32, 0u32)
                }
            } else {
                (0u32, 0u32)
            };
            let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &1u32.to_le_bytes());
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 4) as usize,
                &str_ptr.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &str_len.to_le_bytes(),
            );
        },
    )?;
    // ADR-017 path (b) stub — same shape as `host-call`, distinct
    // WIT slot. Runtime-guest fast path
    // (`#[cfg(feature = "trampoline-inline")]`) reaches
    // `host-call-v2` when the embedder hasn't consciously
    // shadowed the fast wire. `hosts/rust-cm::install_host_provider_dispatcher`
    // provides the real body; this stub keeps the import
    // resolvable + surfaces a clean diagnostic if that shadow
    // isn't installed.
    linker.func_wrap(
        WIT_EMBEDDER_CALLBACKS_MODULE,
        "host-call-v2",
        |mut caller: Caller<'_, HostState>,
         provider: i32,
         _func: i32,
         _args_ptr: i32,
         _args_len: i32,
         ret_ptr: i32| {
            let Some(mem) = caller_memory(&mut caller) else { return; };
            let ret_ptr = ret_ptr as u32;
            let msg = format!(
                "embedder-callbacks.host-call-v2: no HostCallbackDispatcher registered for provider_handle={provider}",
            );
            let msg_bytes = msg.as_bytes();
            let (str_ptr, str_len) = if let Some(p) =
                guest_cabi_realloc(&mut caller, u32::try_from(msg_bytes.len()).unwrap_or(0), 1)
            {
                if mem.write(caller.as_context_mut(), p as usize, msg_bytes).is_ok() {
                    (p, u32::try_from(msg_bytes.len()).unwrap_or(0))
                } else {
                    (0u32, 0u32)
                }
            } else {
                (0u32, 0u32)
            };
            let _ = mem.write(caller.as_context_mut(), ret_ptr as usize, &1u32.to_le_bytes());
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 4) as usize,
                &str_ptr.to_le_bytes(),
            );
            let _ = mem.write(
                caller.as_context_mut(),
                (ret_ptr + 8) as usize,
                &str_len.to_le_bytes(),
            );
        },
    )?;
    Ok(())
}
