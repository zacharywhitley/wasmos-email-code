//! ADR-0026 §F.6e step 3 (2026-08-12) — [`WasmosGrantsIntrospectProvider`],
//! the wasmos-runtime side of the workload-visible grants
//! introspection surface for WasmCm-lane instances.
//!
//! # Wire path
//!
//! Workload (opencv-style component) imports
//! `wasmcm:host/grants-introspect@0.1.0` per its WIT. When the
//! workload calls `list-grants()` or `has-grant(name)`:
//!
//! 1. Runtime-guest's canon-lower trampoline builds an args-frame
//!    (empty for `list-grants`, `[VString(name)]` for `has-grant`)
//!    via `wasmcm-runtime-guest::codec`.
//! 2. Trampoline calls `wasmcm_host_call_v2(handle, func_idx,
//!    args_ptr, args_len, out_results_ptr, out_results_len_ptr,
//!    out_err_ptr)`.
//! 3. `CmHostedLinker`'s shadowing binding (F.6e step 2) reads the
//!    args-frame bytes out of guest memory, looks up
//!    `(handle, func_idx)` in the shared [`wasmcm_cm_host::cm_hosted_linker::CallbackRegistry`],
//!    invokes the closure this module registers.
//! 4. Closure returns a results-frame (`list<grant>` or `bool`
//!    encoded per the runtime-guest codec's tagged wire format).
//! 5. Dispatcher allocates guest memory via `wasmcm_alloc`, writes
//!    the results-frame bytes, publishes `(ptr, len)`.
//! 6. Trampoline decodes the results-frame back into a
//!    `list<grant>` / `bool` and hands it to the workload.
//!
//! # Per-instance provider
//!
//! One `WasmosGrantsIntrospectProvider` per WasmCm-lane instance —
//! each captures its own `Vec<GuestGrant>` in the closures it
//! registers. The provider handle returned by
//! [`Self::register`] is threaded into the imports frame passed to
//! `RuntimeGuest::instantiate_component_with_imports_and_grants`
//! (F.6e step 4) so runtime-guest's dispatch chain routes the
//! workload's `grants-introspect` import to THIS provider.
//!
//! # Codec wire format
//!
//! Bit-identical to `wasmcm-runtime-guest::codec` (documented in
//! that crate's docstring). This module hand-encodes the same tags
//! rather than pulling in the runtime-guest crate as a native dep
//! because that crate is wasm32-targeted; its host-side stubs
//! panic. Cheaper to duplicate the ~7 tag constants + 3 encoding
//! rules than to depend on the whole crate.

use std::sync::Arc;

use wasmcm_cm_host::cm_hosted_linker::ProviderCallback;
use wasmcm_cm_host::component_runtime::RuntimeGuest;

use crate::grants_introspect::GuestGrant;

/// The WIT interface this provider satisfies. Passed verbatim to
/// [`RuntimeGuest::register_host_provider`] so the runtime-guest
/// matches workload imports by name.
pub const INTERFACE_NAME: &str = "wasmcm:host/grants-introspect@0.1.0";

/// Number of function slots the provider exposes. Must match the
/// WIT interface's function count (2: `list-grants`, `has-grant`).
pub const NUM_FUNCS: u32 = 2;

/// Func-slot indices — must match wire order of the WIT interface.
const FUNC_LIST_GRANTS: u32 = 0;
const FUNC_HAS_GRANT: u32 = 1;

// wasmcm-runtime-guest codec tag constants (mirror of
// `crates/wasmcm-runtime-guest/src/codec.rs`). Kept as a stable
// mirror rather than a cross-crate import — see the module-level
// doc for the wasm32-only-dep rationale.
const TAG_BOOL: u32 = 0;
const TAG_STRING: u32 = 12;
const TAG_LIST: u32 = 13;
const TAG_RECORD: u32 = 14;
const TAG_LIST_U8_VIEW: u32 = 25;

/// The workload-side view of the provider handle after
/// [`Self::register`] returns. The caller (F.6e step 4 arm wiring)
/// includes this handle in the imports frame it passes to
/// runtime-guest's instantiate variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmosGrantsIntrospectHandle(pub u32);

/// One-shot factory: registers the provider + its two closures on
/// `runtime_guest` and returns the handle. Consumes `grants`
/// because the closures capture ownership — each provider instance
/// is bound to one grants list.
///
/// See the module-level doc for the wire path this participates
/// in.
///
/// # Errors
/// Wasmtime error surfaced from the underlying
/// [`RuntimeGuest::register_host_provider`] /
/// [`RuntimeGuest::register_provider_callback`] calls.
pub fn register(
    runtime_guest: &RuntimeGuest,
    grants: Vec<GuestGrant>,
) -> wasmtime::Result<WasmosGrantsIntrospectHandle> {
    let handle = runtime_guest.register_host_provider(INTERFACE_NAME, NUM_FUNCS)?;
    // Wrap grants in Arc so both closures share ownership.
    let grants = Arc::new(grants);

    let for_list = Arc::clone(&grants);
    let list_grants_cb: ProviderCallback = Arc::new(move |_args: &[u8]| {
        // `list-grants: func() -> list<grant>` — zero args, one
        // result. Frame is one ComponentValue: List(Record...).
        Ok(encode_list_grants_frame(&for_list))
    });
    runtime_guest.register_provider_callback(handle, FUNC_LIST_GRANTS, list_grants_cb)?;

    let for_has = Arc::clone(&grants);
    let has_grant_cb: ProviderCallback = Arc::new(move |args: &[u8]| {
        // `has-grant: func(name: string) -> bool` — one arg
        // (String), one result (Bool).
        let name = decode_single_string_arg(args)?;
        let found = for_has.iter().any(|g| g.name == name);
        Ok(encode_single_bool_frame(found))
    });
    runtime_guest.register_provider_callback(handle, FUNC_HAS_GRANT, has_grant_cb)?;

    Ok(WasmosGrantsIntrospectHandle(handle))
}

// -----------------------------------------------------------------
// Codec — hand-encoded per the wasmcm-runtime-guest wire format.
// -----------------------------------------------------------------

/// Encode `[List(Record{name:String, body:List<u8>})]` as a
/// results-frame the runtime-guest can decode via its codec's
/// inverse.
///
/// Frame layout (per wasmcm-runtime-guest codec):
/// ```text
/// [u32 total_bytes] [u32 count=1] { encode_value(List(...)) }
/// ```
fn encode_list_grants_frame(grants: &[GuestGrant]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16 + grants.len() * 32);
    buf.extend_from_slice(&[0u8; 4]); // total_bytes placeholder
    put_u32(&mut buf, 1); // count of values in frame = 1 (the list)

    // Encode the single List value.
    put_u32(&mut buf, TAG_LIST);
    put_u32(&mut buf, u32_len(grants.len()));
    for g in grants {
        encode_grant_record(&mut buf, g);
    }

    // Patch total_bytes header.
    let total = u32_len(buf.len());
    buf[..4].copy_from_slice(&total.to_le_bytes());
    buf
}

/// Encode one `grant = record { name: string, body: list<u8> }` as
/// a Record value (tag + field-count + [field-name-bytes + value]*).
fn encode_grant_record(buf: &mut Vec<u8>, g: &GuestGrant) {
    put_u32(buf, TAG_RECORD);
    put_u32(buf, 2); // field count

    // Field 1: name: string
    put_bytes(buf, b"name");
    put_u32(buf, TAG_STRING);
    put_bytes(buf, g.name.as_bytes());

    // Field 2: body: list<u8> — use the LIST_U8_VIEW fast path,
    // inline u8 bytes without per-element boxing.
    put_bytes(buf, b"body");
    put_u32(buf, TAG_LIST_U8_VIEW);
    put_u32(buf, u32_len(g.body.len()));
    buf.extend_from_slice(&g.body);
}

/// Encode `[Bool]` as a results-frame.
fn encode_single_bool_frame(v: bool) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16);
    buf.extend_from_slice(&[0u8; 4]);
    put_u32(&mut buf, 1);
    put_u32(&mut buf, TAG_BOOL);
    buf.push(u8::from(v));
    let total = u32_len(buf.len());
    buf[..4].copy_from_slice(&total.to_le_bytes());
    buf
}

/// Decode a single `String` arg out of an args-frame. Returns the
/// UTF-8 String on success or a diagnostic string on any framing /
/// decoding error.
///
/// Args-frame layout: `[u32 total_bytes] [u32 count] [encoded_value*count]`.
/// This helper expects count=1 and the single value to be
/// `TAG_STRING` with a UTF-8 payload.
fn decode_single_string_arg(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() < 8 {
        return Err(format!(
            "args-frame smaller than 8-byte header: {} bytes",
            bytes.len()
        ));
    }
    let total = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let count = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if total > bytes.len() {
        return Err(format!(
            "args-frame declares total_bytes={total} but buffer is {}",
            bytes.len()
        ));
    }
    if count != 1 {
        return Err(format!(
            "expected exactly 1 arg (the `name: string`), got count={count}"
        ));
    }
    let mut cur = 8;
    if cur + 4 > bytes.len() {
        return Err("args-frame truncated at value tag".into());
    }
    let tag = u32::from_le_bytes([
        bytes[cur],
        bytes[cur + 1],
        bytes[cur + 2],
        bytes[cur + 3],
    ]);
    cur += 4;
    if tag != TAG_STRING {
        return Err(format!("expected TAG_STRING={TAG_STRING}, got tag={tag}"));
    }
    if cur + 4 > bytes.len() {
        return Err("args-frame truncated at string length".into());
    }
    let len = u32::from_le_bytes([
        bytes[cur],
        bytes[cur + 1],
        bytes[cur + 2],
        bytes[cur + 3],
    ]) as usize;
    cur += 4;
    if cur + len > bytes.len() {
        return Err("args-frame truncated at string bytes".into());
    }
    std::str::from_utf8(&bytes[cur..cur + len])
        .map(str::to_owned)
        .map_err(|_| "string arg not valid UTF-8".to_string())
}

// ---- tiny helpers to keep the encoders readable ----

#[inline]
fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[inline]
fn put_bytes(buf: &mut Vec<u8>, b: &[u8]) {
    put_u32(buf, u32_len(b.len()));
    buf.extend_from_slice(b);
}

#[inline]
#[allow(clippy::cast_possible_truncation)]
fn u32_len(n: usize) -> u32 {
    n as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(name: &str, body: &[u8]) -> GuestGrant {
        GuestGrant {
            name: name.into(),
            body: body.to_vec(),
        }
    }

    #[test]
    fn encode_empty_grants_produces_empty_list_frame() {
        let out = encode_list_grants_frame(&[]);
        // Header (total 4) + count (1) + tag_list + list_len (0) = 16 bytes
        // total = 4 (total_bytes) + 4 (count) + 4 (TAG_LIST) + 4 (list_len)
        assert_eq!(out.len(), 16);
        let total = u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize;
        assert_eq!(total, 16);
        let count = u32::from_le_bytes(out[4..8].try_into().unwrap());
        assert_eq!(count, 1, "frame carries 1 top-level value (the list)");
        let tag = u32::from_le_bytes(out[8..12].try_into().unwrap());
        assert_eq!(tag, TAG_LIST);
        let list_len = u32::from_le_bytes(out[12..16].try_into().unwrap());
        assert_eq!(list_len, 0);
    }

    #[test]
    fn encode_single_grant_layout() {
        let grants = vec![g("wasmos:host/kv", &[0xAA, 0xBB])];
        let out = encode_list_grants_frame(&grants);

        // Walk expected layout:
        //   [u32 total_bytes]
        //   [u32 count=1]
        //   [u32 TAG_LIST=13] [u32 list_len=1]
        //   [u32 TAG_RECORD=14] [u32 field_count=2]
        //     [u32 name_len=4] "name" [u32 TAG_STRING=12] [u32 str_len=14] "wasmos:host/kv"
        //     [u32 name_len=4] "body" [u32 TAG_LIST_U8_VIEW=25] [u32 body_len=2] 0xAA 0xBB
        let expected_body_prefix = &[
            /* count */ 1u32, TAG_LIST, /*list_len*/ 1, TAG_RECORD, /*field_count*/ 2,
        ];
        // Verify count + LIST prefix.
        let count = u32::from_le_bytes(out[4..8].try_into().unwrap());
        assert_eq!(count, expected_body_prefix[0]);
        let tag_list = u32::from_le_bytes(out[8..12].try_into().unwrap());
        assert_eq!(tag_list, TAG_LIST);
        let list_len = u32::from_le_bytes(out[12..16].try_into().unwrap());
        assert_eq!(list_len, 1);
        // Record header.
        let tag_record = u32::from_le_bytes(out[16..20].try_into().unwrap());
        assert_eq!(tag_record, TAG_RECORD);
        let field_count = u32::from_le_bytes(out[20..24].try_into().unwrap());
        assert_eq!(field_count, 2);

        // Field 1: "name" -> "wasmos:host/kv"
        let name1_len = u32::from_le_bytes(out[24..28].try_into().unwrap()) as usize;
        assert_eq!(name1_len, 4);
        assert_eq!(&out[28..28 + 4], b"name");
        let tag_string = u32::from_le_bytes(out[32..36].try_into().unwrap());
        assert_eq!(tag_string, TAG_STRING);
        let str_len = u32::from_le_bytes(out[36..40].try_into().unwrap()) as usize;
        assert_eq!(str_len, 14);
        assert_eq!(&out[40..40 + 14], b"wasmos:host/kv");

        // Field 2: "body" -> [0xAA, 0xBB]
        let field2_start = 40 + 14;
        let name2_len = u32::from_le_bytes(
            out[field2_start..field2_start + 4].try_into().unwrap(),
        ) as usize;
        assert_eq!(name2_len, 4);
        assert_eq!(&out[field2_start + 4..field2_start + 8], b"body");
        let tag_lu8 = u32::from_le_bytes(
            out[field2_start + 8..field2_start + 12].try_into().unwrap(),
        );
        assert_eq!(tag_lu8, TAG_LIST_U8_VIEW);
        let body_len = u32::from_le_bytes(
            out[field2_start + 12..field2_start + 16].try_into().unwrap(),
        ) as usize;
        assert_eq!(body_len, 2);
        assert_eq!(
            &out[field2_start + 16..field2_start + 18],
            &[0xAA, 0xBB]
        );

        // Verify total_bytes header matches the actual length.
        let total = u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize;
        assert_eq!(total, out.len());
    }

    #[test]
    fn encode_two_grants_length_sane() {
        let grants = vec![g("cap:a", b""), g("cap:bb", b"\x01\x02\x03")];
        let out = encode_list_grants_frame(&grants);
        assert!(out.len() > 40, "two grants must produce a substantial frame");
        let total = u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize;
        assert_eq!(total, out.len(), "total_bytes header must match buf len");
        let list_len = u32::from_le_bytes(out[12..16].try_into().unwrap());
        assert_eq!(list_len, 2);
    }

    #[test]
    fn encode_bool_frame_layouts() {
        let t = encode_single_bool_frame(true);
        let f = encode_single_bool_frame(false);
        // Header + count + TAG_BOOL + 1-byte payload = 13 bytes
        assert_eq!(t.len(), 13);
        assert_eq!(f.len(), 13);
        let total = u32::from_le_bytes(t[0..4].try_into().unwrap()) as usize;
        assert_eq!(total, 13);
        assert_eq!(u32::from_le_bytes(t[4..8].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(t[8..12].try_into().unwrap()), TAG_BOOL);
        assert_eq!(t[12], 1);
        assert_eq!(f[12], 0);
    }

    #[test]
    fn decode_string_arg_round_trip() {
        // Build a synthetic args-frame carrying VString("wasmos:host/kv")
        let mut buf = Vec::new();
        buf.extend_from_slice(&[0u8; 4]); // total_bytes placeholder
        put_u32(&mut buf, 1); // count
        put_u32(&mut buf, TAG_STRING);
        put_bytes(&mut buf, b"wasmos:host/kv");
        let total = u32_len(buf.len());
        buf[..4].copy_from_slice(&total.to_le_bytes());

        let name = decode_single_string_arg(&buf).expect("valid frame");
        assert_eq!(name, "wasmos:host/kv");
    }

    #[test]
    fn decode_string_arg_rejects_bad_shapes() {
        // Too short for the 8-byte header.
        assert!(decode_single_string_arg(&[0u8; 3]).is_err());
        // Wrong tag.
        let mut buf = Vec::new();
        buf.extend_from_slice(&[0u8; 4]);
        put_u32(&mut buf, 1);
        put_u32(&mut buf, 999); // not TAG_STRING
        buf.push(0);
        let total = u32_len(buf.len());
        buf[..4].copy_from_slice(&total.to_le_bytes());
        assert!(decode_single_string_arg(&buf).is_err());
        // count != 1.
        let mut buf = Vec::new();
        buf.extend_from_slice(&[0u8; 4]);
        put_u32(&mut buf, 5); // count claims 5
        let total = u32_len(buf.len());
        buf[..4].copy_from_slice(&total.to_le_bytes());
        assert!(decode_single_string_arg(&buf).is_err());
    }
}
