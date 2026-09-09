//! Introspection helpers + per-instance WIT introspection.
//!
//! Backing for `wasmos:host/embedder@0.1.0`'s `runtime-instance.introspect`
//! and `runtime-instance.verify-world` methods, plus the simpler
//! export-name / export-count probes the Endive smoke test uses. The
//! runtime guest holds an `Arc<Component>` alongside every
//! `RuntimeInstance` (see `RuntimeState::instances`), so the emit walk
//! reuses the *same* IR that was validated at instantiation time — no
//! re-parse, no drift.
//!
//! The JSON body itself is emitted by `wasmcm_tools_core::component_json::emit_json`
//! — one source of truth shared with the native `wasmcm inspect --wit
//! --format=json` CLI and the standalone `wasmcm-tools-guest` component.

#![allow(clippy::cast_ptr_alignment, clippy::cast_possible_truncation)]

use alloc::vec::Vec;

use crate::host_imports as h;
use crate::runtime_state::with_state;

use super::entry_points::write_err;

/// Number of exports bound on the instance handle. Returns `0` for a
/// bogus handle. Useful for the Endive smoke test to assert that a
/// component's exports were discovered.
///
/// # Safety
///
/// See [`wasmcm_instantiate`].
#[no_mangle]
pub extern "C" fn wasmcm_instance_export_count(instance_handle: u32) -> u32 {
    // ADR-015 INV-5: with_state now RefCell-checks re-entrancy.
    with_state(|state| {
        state
            .instances
            .get(instance_handle as usize)
            .and_then(Option::as_ref)
            .map_or(0, |(_, i)| {
                #[allow(clippy::cast_possible_truncation)]
                {
                    i.export_names().len() as u32
                }
            })
    })
}

/// Write the `index`th export name (UTF-8, no null terminator) into
/// `out_ptr` up to `out_cap` bytes. Returns the number of bytes
/// written (`0` if index out of range).
///
/// # Safety
///
/// `out_ptr..out_ptr+out_cap` must be a valid guest-memory range.
#[no_mangle]
pub extern "C" fn wasmcm_instance_export_name(
    instance_handle: u32,
    index: u32,
    out_ptr: u32,
    out_cap: u32,
) -> u32 {
    // SAFETY: leaf export.
    unsafe {
        with_state(|state| {
            let Some((_, inst)) = state
                .instances
                .get(instance_handle as usize)
                .and_then(Option::as_ref)
            else {
                return 0;
            };
            let names: Vec<&str> = inst.export_names();
            let Some(name) = names.get(index as usize) else {
                return 0;
            };
            let bytes = name.as_bytes();
            let n = core::cmp::min(bytes.len(), out_cap as usize);
            // SAFETY: caller warrants the buffer range.
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr as *mut u8, n);
            #[allow(clippy::cast_possible_truncation)]
            {
                n as u32
            }
        })
    }
}

// Per-instance WIT introspection — see module docs above.

/// Emit the instantiated component's WIT surface as a JSON manifest
/// string (schema: see `wasmcm_tools_core::component_json`).
///
/// Two-call size-then-copy discipline:
///
/// * On the first call the host passes `out_ptr == 0 || out_cap == 0`
///   to learn the byte length of the rendered JSON. The return value
///   is the required byte count; nothing is written.
/// * On the second call the host passes a buffer sized to that byte
///   count. Iff `out_cap >= required`, the JSON bytes are copied into
///   `out_ptr` and the return value is the number of bytes actually
///   written (== the required count). If `out_cap < required`, no
///   bytes are written and the return value is still the required
///   count — the host retries with a bigger buffer.
///
/// Zero return means "unknown instance handle". No `out_err_ptr` slot:
/// the only failure mode is a stale handle, which the host disambiguates
/// via [`wasmcm_instance_export_count`] (zero-return is unambiguous
/// because a real component always renders a non-empty JSON header
/// even when `imports`/`exports` are empty).
///
/// # Safety
///
/// `out_ptr..out_ptr+out_cap` must be a valid range in guest memory
/// when both are non-zero.
#[no_mangle]
pub extern "C" fn wasmcm_instance_introspect(
    instance_handle: u32,
    out_ptr: u32,
    out_cap: u32,
) -> u32 {
    use crate::runtime_state::InstanceHandleGuest;
    use wasmcm_tools_core::component_json::emit_json;
    use wasmcm_tools_core::DEFAULT_WORLD_NAME;
    // SAFETY: leaf export.
    unsafe {
        with_state(|state| {
            let Some(component) = state.instance_component(InstanceHandleGuest(instance_handle))
            else {
                return 0;
            };
            let json = emit_json(DEFAULT_WORLD_NAME, component);
            let bytes = json.as_bytes();
            #[allow(clippy::cast_possible_truncation)]
            let needed = bytes.len() as u32;
            if out_ptr != 0 && out_cap >= needed {
                // SAFETY: caller warrants the buffer range.
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr as *mut u8, bytes.len());
            }
            needed
        })
    }
}

/// Introspect a parsed-but-not-yet-instantiated component. Same probe /
/// copy contract and JSON body shape as [`wasmcm_instance_introspect`];
/// the only difference is the handle keys into `state.components`
/// rather than `state.instances`. Callers wire this before
/// `wasmcm_instantiate_with_imports_v2` so a JS-side driver can build a
/// `funcIdx → name` map that matches the runtime's import-walk order
/// (the wit-parser IndexMap order the wit-js-bindgen `_positional`
/// fallback uses does NOT match the componentized order once the
/// component has been through a wit-bindgen emit + re-parse round-trip,
/// so position-keyed dispatch is fragile without a runtime-authoritative
/// resolver — see bytecodealliance/wasm-tools#2618).
///
/// Zero return means "unknown component handle".
///
/// # Safety
///
/// `out_ptr..out_ptr+out_cap` must be a valid range in guest memory
/// when both are non-zero.
#[no_mangle]
pub extern "C" fn wasmcm_component_introspect(
    component_handle: u32,
    out_ptr: u32,
    out_cap: u32,
) -> u32 {
    use crate::runtime_state::ComponentHandle;
    use wasmcm_tools_core::component_json::emit_json;
    use wasmcm_tools_core::DEFAULT_WORLD_NAME;
    // SAFETY: leaf export.
    unsafe {
        with_state(|state| {
            let Some(component) = state.component(ComponentHandle(component_handle)) else {
                return 0;
            };
            let json = emit_json(DEFAULT_WORLD_NAME, component);
            let bytes = json.as_bytes();
            #[allow(clippy::cast_possible_truncation)]
            let needed = bytes.len() as u32;
            if out_ptr != 0 && out_cap >= needed {
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr as *mut u8, bytes.len());
            }
            needed
        })
    }
}

/// Verify the instantiated component's declared world structurally
/// satisfies `expected_wit` (WIT-source text at `(expected_wit_ptr,
/// expected_wit_len)`).
///
/// Delegates to `wasmcm_tools_core::validate_against::compare_world`
/// — the same walker `wasmcm validate --against` uses natively —
/// re-parsing the expected WIT via `wit_parser::Resolve::push_str`.
/// The instance's parsed [`wasmcm_ir::Component`] IR is reused directly
/// (no re-parse) because the guest holds an `Arc<Component>` alongside
/// every `RuntimeInstance`.
///
/// Returns `0` on match; a non-zero `h::HOST_ERR_*` tag on mismatch
/// with the diagnostic written into the 16-byte `out_err_ptr` slot
/// (same wire format as every other v2 export). Failure modes:
///
/// * `HOST_ERR_INVALID_HANDLE` — stale instance handle.
/// * `HOST_ERR_INVALID` — WIT text is not UTF-8, WIT parse fails,
///   no unique world can be selected, or one-or-more subtype
///   mismatches; the message carries a `\n`-joined diagnostic list.
///
/// # WIT-source contract
///
/// `expected_wit` must be *self-contained* — [`wit_parser::Resolve::push_str`]
/// does not touch the filesystem. Sources with `use ns:pkg/…` clauses
/// must be assembled on the caller's side before hitting this export
/// (or use the native CLI's `wasmcm validate --against <path>` mode,
/// which honors a sibling `deps/` tree).
///
/// # Safety
///
/// `expected_wit_ptr..expected_wit_ptr+expected_wit_len` must reference
/// a valid guest-memory UTF-8 range. `out_err_ptr` must reference a
/// writable 16-byte slot (or be zero to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_instance_verify_world(
    instance_handle: u32,
    expected_wit_ptr: u32,
    expected_wit_len: u32,
    out_err_ptr: u32,
) -> u32 {
    use crate::runtime_state::InstanceHandleGuest;
    use wasmcm_tools_core::validate_against::compare_world;
    use wit_parser::Resolve;

    // SAFETY: caller warrants the WIT text range.
    let wit_bytes = unsafe {
        core::slice::from_raw_parts(expected_wit_ptr as *const u8, expected_wit_len as usize)
    };
    let Ok(expected_wit) = core::str::from_utf8(wit_bytes) else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "verify-world: expected WIT text is not valid UTF-8",
            0,
        );
        return h::HOST_ERR_INVALID;
    };

    let mut resolve = Resolve::default();
    let pkg_id = match resolve.push_str("<expected>", expected_wit) {
        Ok(id) => id,
        Err(e) => {
            let msg = alloc::format!("verify-world: expected WIT failed to parse: {e:#}");
            write_err(out_err_ptr, h::HOST_ERR_INVALID, &msg, 0);
            return h::HOST_ERR_INVALID;
        }
    };
    let world_id = match resolve.select_world(&[pkg_id], None) {
        Ok(id) => id,
        Err(e) => {
            let msg = alloc::format!("verify-world: expected WIT world selection failed: {e:#}");
            write_err(out_err_ptr, h::HOST_ERR_INVALID, &msg, 0);
            return h::HOST_ERR_INVALID;
        }
    };

    // ADR-015 INV-5: with_state RefCell-checks re-entrancy internally;
    // `compare_world` borrows the `&Component` for the duration of a
    // single call — no re-entrancy through the guest during that span.
    let (found, issues) =
        with_state(
            |state| match state.instance_component(InstanceHandleGuest(instance_handle)) {
                Some(component) => (true, compare_world(&resolve, world_id, component)),
                None => (false, Vec::new()),
            },
        );
    if !found {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "verify-world: instance handle out of range",
            0,
        );
        return h::HOST_ERR_INVALID_HANDLE;
    }
    if !issues.is_empty() {
        let msg = alloc::format!(
            "verify-world: component does not satisfy declared world:\n  {}",
            issues.join("\n  ")
        );
        write_err(out_err_ptr, h::HOST_ERR_INVALID, &msg, 0);
        return h::HOST_ERR_INVALID;
    }
    0
}
