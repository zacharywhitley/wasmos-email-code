//! `host:wamr/native-symbols` — register host functions.
//!
//! Design: WAMR's `wasm_runtime_register_natives` must be called BEFORE any
//! module gets instantiated (imports are resolved at instantiate-time). But
//! the WIT surface for `native-symbols.register` is invoked whenever the
//! adapter feels like it — potentially before OR after the first module
//! load. To reconcile the two, registrations are staged in a process-global
//! pending list and drained into WAMR the first time `module_from_bytes`
//! (or the belt-and-suspenders drain in `instance_new`) fires. After drain,
//! further registration attempts return `Err` — silently dropping them
//! would let guests reference symbols that were never actually registered,
//! and produce a much more confusing "unlinked import" error at
//! instantiate-time.
//!
//! Why process-global (not a field on `WamrRuntime`): the underlying
//! `wamr_rust_sdk::Runtime` is itself a process singleton (see
//! `GLOBAL_RUNTIME` in the crate root). Registrations apply to that
//! singleton and are therefore process-scoped by construction. Putting the
//! pending store on `WamrRuntime` (which contains no state and is
//! duplicable) would only muddy that.
//!
//! The dispatch sub-module keeps the RAW-ABI trampoline that WAMR calls
//! into for every registered native — see its header for the lock-ordering
//! contract.

use crate::{WamrError, WamrRuntime, WamrValue};

/// Register a native symbol. Enqueues into the deferred store; the real
/// `wasm_runtime_register_natives_raw` call fires at the first
/// `module_from_bytes` / `instance_new`. Errors out if that drain has
/// already happened — WAMR does not support registering natives after
/// instantiation.
///
/// **Two-step contract** — `native_symbol_register` only enqueues the
/// SYMBOL so WAMR's import-link check passes at instantiate time. Actual
/// call dispatch requires a matching entry in the dispatch table keyed
/// by `callback` — install one via [`dispatch_install`] (or use
/// [`native_symbol_register_with_dispatch`] to do both atomically). If a
/// guest calls a registered symbol that has no dispatch entry, the
/// trampoline sets a WAMR exception ("no dispatch entry for CallbackId
/// …") — the instance traps with that message; nothing corrupts.
pub fn native_symbol_register(
    _runtime: &WamrRuntime,
    module_name: &str,
    function_name: &str,
    signature: NativeSignature,
    callback: CallbackId,
) -> Result<(), WamrError> {
    deferred_natives::register(module_name, function_name, signature, callback)
}

/// One-call variant of [`native_symbol_register`] that ALSO installs a
/// host closure into the dispatch table keyed by `callback` — the
/// natural surface for pure-Rust embedders who own the closure at
/// registration time.
///
/// Order: dispatch entry FIRST, then symbol registration. If symbol
/// registration errors (e.g. registration after drain), the dispatch
/// entry is rolled back so callers don't get a stale mapping.
///
/// `closure` receives args decoded from WAMR per the registered
/// signature and returns a values vec matching the result types. A
/// single result (per Wasm 1.0 core) is written back; multi-return
/// results are truncated to the first.
pub fn native_symbol_register_with_dispatch<F>(
    runtime: &WamrRuntime,
    module_name: &str,
    function_name: &str,
    signature: NativeSignature,
    callback: CallbackId,
    closure: F,
) -> Result<(), WamrError>
where
    F: Fn(&[WamrValue]) -> Result<Vec<WamrValue>, WamrError> + Send + Sync + 'static,
{
    dispatch::install(callback, signature.clone(), std::sync::Arc::new(closure));
    match native_symbol_register(runtime, module_name, function_name, signature, callback) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Roll back the dispatch entry so a caller who retried with a
            // different id / rebuilt state doesn't see a stale map.
            dispatch::remove(callback);
            Err(e)
        }
    }
}

/// Install a host closure into the dispatch table under `callback` —
/// standalone counterpart of [`native_symbol_register_with_dispatch`]
/// for embedders that separate symbol registration (may happen via the
/// WIT bindings from a guest adapter) from closure installation (native
/// side, holds the Rust state).
///
/// Later calls with the same `callback` REPLACE the entry.
pub fn dispatch_install<F>(callback: CallbackId, signature: NativeSignature, closure: F)
where
    F: Fn(&[WamrValue]) -> Result<Vec<WamrValue>, WamrError> + Send + Sync + 'static,
{
    dispatch::install(callback, signature, std::sync::Arc::new(closure));
}

/// Remove a dispatch entry. Returns true if one existed.
pub fn dispatch_remove(callback: CallbackId) -> bool {
    dispatch::remove(callback)
}

pub type CallbackId = u32;

/// Parse a WAMR-form native-symbol signature string (e.g. `"(*~i)i"`,
/// `"(*~$)"`, `"(iI)F"`) into a `NativeSignature`. Inverse of the
/// letter-form encoding this crate writes at register time; see the
/// `deferred_natives::parse_signature_string` doc for the accepted
/// grammar and error taxonomy. Round-trippable with any signature this
/// crate emits.
pub use deferred_natives::parse_signature_string;

#[derive(Debug, Clone)]
pub struct NativeSignature {
    pub params: Vec<ValType>,
    pub results: Vec<ValType>,
}

/// Native-symbol parameter / result type slot. The four primitives map
/// 1:1 to WAMR sig letters `i` / `I` / `f` / `F`; the extended variants
/// map to the multi-char sig codes `*~` and `$` (dispatch-callback
/// **parameters only** — see the doc note on `signature_string`).
///
/// Stays `Copy` because every variant is a unit tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
    /// Paired `*~` — pointer to a linear-memory buffer plus a following
    /// length. From the wasm caller's stack this is TWO i32 slots (ptr,
    /// len); the trampoline decodes both into a single
    /// `WamrValue::Bytes`. Only meaningful as a `params` entry; using
    /// this in `results` errors at `signature_string` time because
    /// returning host-side allocated buffers into guest memory is out
    /// of scope for this dispatch surface (guests supply an output
    /// buffer + return the written length instead).
    Bytes,
    /// `$` — null-terminated string in linear memory. One i32 slot at
    /// the wasm caller boundary (the offset); the trampoline walks
    /// until NUL and decodes into `WamrValue::String`. Same
    /// params-only restriction as `Bytes`.
    String,
}

/// Deferred native-symbol registration store — process-global. See the
/// header comment on the `native-symbols.wit` section above for the
/// full rationale.
///
/// The state-machine surface (register / drain / error-after-drain) is
/// compiled in every mode so unit tests can exercise it without needing
/// WAMR. The FFI call (`wasm_runtime_register_natives`) is
/// `#[cfg(feature = "wamr")]`; in skeleton mode the drain still flips the
/// "drained" flag so late-register attempts fail identically.
pub(crate) mod deferred_natives {
    use crate::{CallbackId, NativeSignature, ValType, WamrError};
    use std::ffi::CString;
    use std::sync::{LazyLock, Mutex};

    /// Snapshot of one native-symbol registration. Boxed at drain time so
    /// WAMR's retained pointers stay valid for the lifetime of the process.
    pub(crate) struct PendingReg {
        // module_name lives at least as long as the leaked Box holding
        // this PendingReg (i.e., forever); WAMR will keep the raw ptr.
        // Read-through-pointer in feature=wamr mode via .as_ptr() at
        // drain time. In skeleton mode the field is retained (correct
        // lifetime) but never dereferenced — hence the conditional
        // dead_code allow.
        #[cfg_attr(not(feature = "wamr"), allow(dead_code))]
        pub(crate) module_name: CString,
        // Per-symbol names / signatures kept aligned with `syms[i]`.
        // Prefixed with `_` — reads happen through the pointers stored
        // in `syms`, not by name here.
        pub(crate) _names: Vec<CString>,
        pub(crate) _sigs: Vec<CString>,
        #[cfg(feature = "wamr")]
        pub(crate) syms: Vec<wamr_sys::NativeSymbol>,
    }

    // SAFETY: PendingReg holds pointers into its own CString heap
    // allocations. After construction it is `Box::leak`ed into a
    // static-lifetime slot; nothing ever moves the PendingReg after
    // that, so the pointers stay valid. The Send impl is needed because
    // the mutex-guarded pending vec crosses thread boundaries when the
    // linker adds it from a wasmtime worker.
    unsafe impl Send for PendingReg {}

    struct State {
        drained: bool,
        pending: Vec<PendingReg>,
    }

    static DEFERRED: LazyLock<Mutex<State>> = LazyLock::new(|| {
        Mutex::new(State {
            drained: false,
            pending: Vec::new(),
        })
    });

    /// Convert a portable `NativeSignature` into WAMR's letter-form
    /// signature string. From `wasm_export.h` (WAMR native signature
    /// grammar):
    ///
    /// | code | meaning                                      |
    /// |------|----------------------------------------------|
    /// | `i`  | i32                                          |
    /// | `I`  | i64                                          |
    /// | `f`  | f32                                          |
    /// | `F`  | f64                                          |
    /// | `*~` | pointer to linear-memory buffer + length     |
    /// | `$`  | null-terminated string                       |
    /// | `r`  | externref (not surfaced by this crate)       |
    ///
    /// Params inside `(...)`; return type (if any) after the `)`.
    /// WAMR's signature grammar only encodes a single return kind;
    /// callers with multi-return native functions get truncated to the
    /// first (register-time TODO to warn).
    ///
    /// **Return type restriction** — `Bytes` and `String` are host-callback
    /// PARAMETERS only. Returning `*~` or `$` would require the host
    /// closure to allocate linear-memory space in the guest, which this
    /// dispatch surface does not do (WIT convention is caller-supplied
    /// output buffers). Attempting to include either in `sig.results`
    /// returns `Err`.
    pub(crate) fn signature_string(sig: &NativeSignature) -> Result<CString, WamrError> {
        fn letter(v: &ValType) -> &'static str {
            match v {
                ValType::I32 => "i",
                ValType::I64 => "I",
                ValType::F32 => "f",
                ValType::F64 => "F",
                ValType::Bytes => "*~",
                ValType::String => "$",
            }
        }
        // Reject Bytes / String in the result position — see doc comment.
        for (i, r) in sig.results.iter().enumerate() {
            if matches!(r, ValType::Bytes | ValType::String) {
                return Err(WamrError {
                    message: format!(
                        "signature_string: result[{i}] is {r:?} — Bytes/String are \
                         parameter-only in this dispatch surface (a wasm-side output \
                         buffer + I32 length return is the WIT convention)"
                    ),
                    code: None,
                });
            }
        }
        let mut s = String::from("(");
        for p in &sig.params {
            s.push_str(letter(p));
        }
        s.push(')');
        if let Some(first) = sig.results.first() {
            s.push_str(letter(first));
        }
        // Signature is ASCII by construction — no interior NULs possible.
        Ok(CString::new(s).expect("signature string is ASCII with no NULs"))
    }

    /// Inverse of `signature_string` — parse a WAMR-form signature
    /// (`"(*~$i)i"` and friends) back into a `NativeSignature`. Kept
    /// alongside the writer so round-trip tests can catch drift; also
    /// exposed for embedders that receive raw signature strings from
    /// external configuration and want to route them through the same
    /// register/install pathway.
    ///
    /// Grammar accepted (mirrors WAMR C code, restricted to what this
    /// crate marshals):
    ///
    ///   sig       := '(' *param_code ')' ?result_code
    ///   param_code := 'i' | 'I' | 'f' | 'F' | '*~' | '$'
    ///   result_code := 'i' | 'I' | 'f' | 'F'
    ///
    /// Explicit errors — no panics on malformed input:
    ///
    /// - `'*'` NOT followed by `'~'` → "`*` must be followed by `~`"
    /// - `'~'` in any position other than immediately after `'*'` →
    ///   "`~` only valid after `*`"
    /// - `'*~'` or `'$'` in the result slot →
    ///   "Bytes/String not allowed in result position"
    /// - `'r'` (externref) → "externref sig code 'r' not supported"
    /// - any other char / missing `(` / missing `)` → structural error
    // Single-purpose state-machine parser; splitting into helpers would
    // make the grammar harder to follow than the linear match already
    // is. Silence the pedantic length lint at the definition site.
    #[allow(clippy::too_many_lines)]
    pub fn parse_signature_string(s: &str) -> Result<NativeSignature, WamrError> {
        let bytes = s.as_bytes();
        let mut i = 0usize;
        if bytes.first() != Some(&b'(') {
            return Err(WamrError {
                message: format!("parse_signature_string: expected leading '(', got {s:?}"),
                code: None,
            });
        }
        i += 1;
        let mut params: Vec<ValType> = Vec::new();
        loop {
            let Some(&c) = bytes.get(i) else {
                return Err(WamrError {
                    message: format!(
                        "parse_signature_string: unterminated params list — missing ')' in {s:?}"
                    ),
                    code: None,
                });
            };
            if c == b')' {
                i += 1;
                break;
            }
            match c {
                b'i' => {
                    params.push(ValType::I32);
                    i += 1;
                }
                b'I' => {
                    params.push(ValType::I64);
                    i += 1;
                }
                b'f' => {
                    params.push(ValType::F32);
                    i += 1;
                }
                b'F' => {
                    params.push(ValType::F64);
                    i += 1;
                }
                b'*' => {
                    // `*` must be followed by `~` — pair them into one
                    // Bytes slot.
                    match bytes.get(i + 1) {
                        Some(&b'~') => {
                            params.push(ValType::Bytes);
                            i += 2;
                        }
                        _ => {
                            return Err(WamrError {
                                message: format!(
                                    "parse_signature_string: `*` must be followed by `~` \
                                     at byte {i} in {s:?}"
                                ),
                                code: None,
                            });
                        }
                    }
                }
                b'~' => {
                    // A bare `~` (not consumed above by the `*` arm)
                    // is a grammar violation.
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: `~` only valid after `*` \
                             at byte {i} in {s:?}"
                        ),
                        code: None,
                    });
                }
                b'$' => {
                    params.push(ValType::String);
                    i += 1;
                }
                b'r' => {
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: externref sig code `r` not \
                             supported (dispatch surface does not marshal host refs) \
                             at byte {i} in {s:?}"
                        ),
                        code: None,
                    });
                }
                other => {
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: unrecognized param code {:?} at byte {i} \
                             in {s:?}",
                            other as char
                        ),
                        code: None,
                    });
                }
            }
        }
        // Result slot: at most one primitive code. `*~` / `$` are
        // parameter-only per the writer's contract.
        let results: Vec<ValType> = if i == bytes.len() {
            Vec::new()
        } else {
            let c = bytes[i];
            let t = match c {
                b'i' => ValType::I32,
                b'I' => ValType::I64,
                b'f' => ValType::F32,
                b'F' => ValType::F64,
                b'*' | b'$' => {
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: Bytes/String not allowed in \
                             result position (byte {i} in {s:?})"
                        ),
                        code: None,
                    });
                }
                b'~' => {
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: `~` only valid after `*` \
                             at byte {i} in {s:?}"
                        ),
                        code: None,
                    });
                }
                other => {
                    return Err(WamrError {
                        message: format!(
                            "parse_signature_string: unrecognized result code {:?} \
                             at byte {i} in {s:?}",
                            other as char
                        ),
                        code: None,
                    });
                }
            };
            if i + 1 != bytes.len() {
                return Err(WamrError {
                    message: format!(
                        "parse_signature_string: trailing input after result code \
                         at byte {} in {s:?}",
                        i + 1
                    ),
                    code: None,
                });
            }
            vec![t]
        };
        Ok(NativeSignature { params, results })
    }

    /// Real dispatch trampoline — one trampoline for every registered
    /// symbol, differentiated per-call by the `attachment` slot on
    /// WAMR's `NativeSymbol` (populated at register time with the
    /// caller's `CallbackId`, recovered here via
    /// `wasm_runtime_get_function_attachment`).
    ///
    /// Uses WAMR's RAW native ABI (`wasm_runtime_register_natives_raw`)
    /// rather than the typed ABI. The raw ABI passes every arg through
    /// a `uint64*` slot array with the signature interpreted at the
    /// callee — exactly the shape we need for dynamic dispatch keyed by
    /// a runtime signature; the typed ABI would require a distinct
    /// trampoline per signature (or libffi / inline asm) which is a
    /// heavier lift for zero gain here.
    ///
    /// Per `native_raw_get_arg` in WAMR's `wasm_export.h`, each param —
    /// regardless of width — occupies one u64 slot with the value cast
    /// from the low bits. Returns write back to `args[0]` cast to the
    /// return type. This trampoline honors that contract.
    ///
    /// Errors surface as WAMR exceptions (via
    /// `wasm_runtime_set_exception`), so guest-side call sites see a
    /// clean trap with a message instead of an aborted process. Cases:
    /// - no dispatch entry for the CallbackId
    /// - closure returned Err
    /// - result-type / result-value mismatch
    #[cfg(feature = "wamr")]
    pub(crate) unsafe extern "C" fn dispatch_trampoline_raw(
        exec_env: wamr_sys::wasm_exec_env_t,
        args: *mut u64,
    ) {
        use super::dispatch;
        use crate::{ValType, WamrValue};
        use std::ffi::CString;

        // Retrieve CallbackId from the NativeSymbol's `attachment` slot,
        // populated by `register` above with `callback as usize as *mut _`.
        // Round-trip cast reads the same bits back out as u32.
        let att = wamr_sys::wasm_runtime_get_function_attachment(exec_env);
        let cid = att as usize as CallbackId;

        // Fallible helper: on any error, set a WAMR exception and let
        // the interpreter trap. Never panic — panicking across an FFI
        // boundary into WAMR-generated code is undefined behavior.
        let set_exc = |msg: String| {
            let inst = unsafe { wamr_sys::wasm_runtime_get_module_inst(exec_env) };
            // NULs shouldn't appear in host-composed messages; if they
            // do, fall back to a static string rather than panic.
            let cmsg = CString::new(msg).unwrap_or_else(|_| {
                CString::new("host-wamr: exception message contained NUL")
                    .expect("static string has no NUL")
            });
            unsafe { wamr_sys::wasm_runtime_set_exception(inst, cmsg.as_ptr()) };
        };

        let entry = match dispatch::get(cid) {
            Some(e) => e,
            None => {
                set_exc(format!(
                    "host-wamr: no dispatch entry for CallbackId {cid} \
                     (dispatch_install must precede invocation)"
                ));
                return;
            }
        };

        let sig = &entry.signature;
        let mut wargs = Vec::with_capacity(sig.params.len());
        // Slot index is TRACKED separately from param index: primitives
        // and `$` consume one u64 slot each; `*~` consumes two (pointer
        // then length). WAMR's RAW ABI packs each wasm-side stack cell
        // into its own u64 slot regardless of type width, so a
        // `(*~$)` signature reads 2 + 1 = 3 slots.
        let mut slot_idx: usize = 0;
        // Cache the module inst once for buffer/string decoding — the
        // WAMR helper does a hashmap lookup on each call, no point
        // paying it per arg.
        let module_inst = unsafe { wamr_sys::wasm_runtime_get_module_inst(exec_env) };
        for (arg_idx, ty) in sig.params.iter().enumerate() {
            match ty {
                ValType::I32 => {
                    let slot = unsafe { *args.add(slot_idx) };
                    slot_idx += 1;
                    wargs.push(WamrValue::I32(slot as u32 as i32));
                }
                ValType::I64 => {
                    let slot = unsafe { *args.add(slot_idx) };
                    slot_idx += 1;
                    wargs.push(WamrValue::I64(slot as i64));
                }
                ValType::F32 => {
                    let slot = unsafe { *args.add(slot_idx) };
                    slot_idx += 1;
                    wargs.push(WamrValue::F32(f32::from_bits(slot as u32)));
                }
                ValType::F64 => {
                    let slot = unsafe { *args.add(slot_idx) };
                    slot_idx += 1;
                    wargs.push(WamrValue::F64(f64::from_bits(slot)));
                }
                ValType::Bytes => {
                    // Two-slot decode: [offset, length]. Both wasm-side
                    // i32s land in the low 32 bits of a u64 slot;
                    // strip to u32 first so a stray sign-extended high
                    // half from a caller can't be misread as length.
                    let raw_off = unsafe { *args.add(slot_idx) };
                    let raw_len = unsafe { *args.add(slot_idx + 1) };
                    slot_idx += 2;
                    let offset = u64::from(raw_off as u32);
                    let len = u64::from(raw_len as u32);
                    // Bounds-check via WAMR before we can safely
                    // materialize a native pointer. The validate helper
                    // ALSO sets a WAMR exception on failure per its
                    // header contract, but we set our own message so
                    // the trap carries the argument index and offsets
                    // the caller actually saw — much easier to
                    // diagnose than WAMR's generic "out of bounds".
                    let ok = unsafe {
                        wamr_sys::wasm_runtime_validate_app_addr(module_inst, offset, len)
                    };
                    if !ok {
                        set_exc(format!(
                            "host-wamr: dispatch arg {arg_idx} out of bounds \
                             (offset={offset}, len={len})"
                        ));
                        return;
                    }
                    let native =
                        unsafe { wamr_sys::wasm_runtime_addr_app_to_native(module_inst, offset) };
                    if native.is_null() {
                        set_exc(format!(
                            "host-wamr: dispatch arg {arg_idx} addr_app_to_native \
                             returned NULL (offset={offset}, len={len})"
                        ));
                        return;
                    }
                    // SAFETY: validate_app_addr returned true, so
                    // `native..native+len` sits inside guest linear
                    // memory; the slice is contiguous by wasm memory
                    // model. Copy immediately — we drop back into the
                    // closure with an OWNED Vec, so a subsequent memory
                    // grow (which invalidates the native pointer) is
                    // harmless. Zero-length is well-defined for
                    // from_raw_parts as long as the pointer is
                    // dereferenceable at the base (validate guaranteed
                    // that when len == 0).
                    let bytes: Vec<u8> = unsafe {
                        std::slice::from_raw_parts(native as *const u8, len as usize).to_vec()
                    };
                    wargs.push(WamrValue::Bytes(bytes));
                }
                ValType::String => {
                    // One-slot decode: [offset]. Length is discovered
                    // via NUL walk (WAMR's validate_app_str_addr walks
                    // it under the hood as part of the validation).
                    let raw_off = unsafe { *args.add(slot_idx) };
                    slot_idx += 1;
                    let offset = u64::from(raw_off as u32);
                    let ok = unsafe {
                        wamr_sys::wasm_runtime_validate_app_str_addr(module_inst, offset)
                    };
                    if !ok {
                        set_exc(format!(
                            "host-wamr: dispatch arg {arg_idx} not a valid app-space \
                             string (offset={offset})"
                        ));
                        return;
                    }
                    let native =
                        unsafe { wamr_sys::wasm_runtime_addr_app_to_native(module_inst, offset) };
                    if native.is_null() {
                        set_exc(format!(
                            "host-wamr: dispatch arg {arg_idx} addr_app_to_native \
                             returned NULL (offset={offset})"
                        ));
                        return;
                    }
                    // SAFETY: validate_app_str_addr confirmed a NUL
                    // terminator lives inside guest memory; CStr::from_ptr
                    // walks until that NUL. `to_string_lossy` converts
                    // invalid UTF-8 to U+FFFD rather than trapping —
                    // strict-UTF8 opt-in is a follow-up if a caller
                    // needs it (would surface as a separate ValType
                    // variant / trap).
                    let s = unsafe {
                        std::ffi::CStr::from_ptr(native as *const std::os::raw::c_char)
                            .to_string_lossy()
                            .into_owned()
                    };
                    wargs.push(WamrValue::String(s));
                }
            }
        }

        // Catch panics from user closures — Rust unwinding across an
        // extern "C" boundary into WAMR is UB. Convert to a WAMR
        // exception with a clear message.
        let call = std::panic::AssertUnwindSafe(|| (entry.callback)(&wargs));
        let result = match std::panic::catch_unwind(call) {
            Ok(r) => r,
            Err(_) => {
                set_exc(format!("host-wamr callback (CallbackId {cid}) panicked"));
                return;
            }
        };

        match result {
            Ok(rets) => {
                // Wasm 1.0 core is single-return. If the signature
                // declares no results, we're done. If it declares one,
                // pack the first returned value into args[0].
                if let (Some(rty), Some(r)) = (sig.results.first(), rets.first()) {
                    let bits: u64 = match (rty, r) {
                        (ValType::I32, WamrValue::I32(x)) => *x as u32 as u64,
                        (ValType::I64, WamrValue::I64(x)) => *x as u64,
                        (ValType::F32, WamrValue::F32(x)) => u64::from(x.to_bits()),
                        (ValType::F64, WamrValue::F64(x)) => x.to_bits(),
                        _ => {
                            set_exc(format!(
                                "host-wamr callback (CallbackId {cid}): \
                                 result type/value mismatch (sig {rty:?}, \
                                 value {r:?})"
                            ));
                            return;
                        }
                    };
                    // SAFETY: WAMR's raw ABI reserves args[0] for the
                    // return value even when the sig has no params.
                    unsafe { *args = bits };
                }
            }
            Err(e) => {
                set_exc(format!("host-wamr callback: {}", e.message));
            }
        }
    }

    pub(crate) fn register(
        module_name: &str,
        function_name: &str,
        signature: NativeSignature,
        callback: CallbackId,
    ) -> Result<(), WamrError> {
        // Guard against interior NULs BEFORE touching global state.
        let module_cs = CString::new(module_name).map_err(|_| WamrError {
            message: format!(
                "native_symbol_register: module name {module_name:?} contains interior NUL"
            ),
            code: None,
        })?;
        let name_cs = CString::new(function_name).map_err(|_| WamrError {
            message: format!(
                "native_symbol_register: function name {function_name:?} contains interior NUL"
            ),
            code: None,
        })?;
        // signature_string can now fail — it rejects Bytes/String in the
        // result slot (parameter-only per the dispatch-surface contract).
        // Propagate the diagnostic to the caller unchanged.
        let sig_cs = signature_string(&signature)?;

        let mut guard = DEFERRED.lock().expect("deferred natives mutex poisoned");
        if guard.drained {
            return Err(WamrError {
                message: format!(
                    "native_symbol_register({module_name:?}/{function_name:?}): \
                     registration must precede module load; WAMR requires all \
                     native symbols to be present at instantiation time"
                ),
                code: None,
            });
        }

        #[cfg(feature = "wamr")]
        let syms = {
            let sym = wamr_sys::NativeSymbol {
                symbol: name_cs.as_ptr(),
                func_ptr: dispatch_trampoline_raw as *mut _,
                signature: sig_cs.as_ptr(),
                // WAMR preserves this pointer and exposes it via
                // `wasm_runtime_get_function_attachment(exec_env)` inside
                // the native call — the trampoline reads it back to pick
                // a CallbackId → host closure from the dispatch table.
                attachment: callback as usize as *mut _,
            };
            vec![sym]
        };

        guard.pending.push(PendingReg {
            module_name: module_cs,
            _names: vec![name_cs],
            _sigs: vec![sig_cs],
            #[cfg(feature = "wamr")]
            syms,
        });
        // Silence "unused" on skeleton builds where `callback` isn't
        // consumed into a NativeSymbol.
        let _ = callback;
        Ok(())
    }

    /// Drain pending registrations into WAMR. Idempotent — a second call
    /// is a no-op. Called from `module_from_bytes` and `instance_new`.
    pub(crate) fn drain_into_wamr() {
        let mut guard = DEFERRED.lock().expect("deferred natives mutex poisoned");
        if guard.drained {
            return;
        }
        let pending = std::mem::take(&mut guard.pending);
        guard.drained = true;
        // Drop the mutex BEFORE calling into WAMR — the FFI may (in
        // principle) reenter host code that touches DEFERRED.
        drop(guard);

        for reg in pending {
            // Box::leak: WAMR retains raw pointers into `reg.syms` and
            // the CString buffers. Nothing may move or free them. The
            // process-global runtime never gets torn down, so leaking
            // is the right lifetime.
            let leaked: &'static mut PendingReg = Box::leak(Box::new(reg));
            #[cfg(feature = "wamr")]
            {
                // Use the RAW register variant — see the
                // `dispatch_trampoline_raw` doc comment for why. Both
                // typed and raw registrations satisfy WAMR's import
                // linker check identically; the difference is only in
                // the calling convention at invocation time.
                let ok = unsafe {
                    wamr_sys::wasm_runtime_register_natives_raw(
                        leaked.module_name.as_ptr(),
                        leaked.syms.as_mut_ptr(),
                        leaked.syms.len() as u32,
                    )
                };
                if !ok {
                    // Log to stderr — we can't propagate an error out of
                    // module load, and the guest's subsequent
                    // import-link failure will surface a proper
                    // module-load error to the caller.
                    eprintln!(
                        "host-wamr: wasm_runtime_register_natives_raw failed for module {:?}",
                        leaked.module_name
                    );
                }
            }
            #[cfg(not(feature = "wamr"))]
            {
                // No FFI to call. Retaining `leaked` is fine — the
                // pointers into its CStrings are still valid, they
                // just aren't handed to anything.
                let _ = leaked;
            }
        }
    }

    /// Test-only introspection helpers — not part of the public API.
    #[cfg(test)]
    pub(crate) fn reset_for_tests() {
        let mut guard = DEFERRED.lock().expect("deferred natives mutex poisoned");
        // NOTE: does not reclaim leaked pointers from previous drains —
        // it only clears the pending vec and lowers the drained flag so
        // a subsequent register/drain cycle can be exercised.
        guard.pending.clear();
        guard.drained = false;
    }

    #[cfg(test)]
    pub(crate) fn pending_len() -> usize {
        DEFERRED
            .lock()
            .expect("deferred natives mutex poisoned")
            .pending
            .len()
    }

    #[cfg(test)]
    pub(crate) fn is_drained() -> bool {
        DEFERRED
            .lock()
            .expect("deferred natives mutex poisoned")
            .drained
    }
}

// -----------------------------------------------------------------------------
// Dispatch table — CallbackId → (signature, host closure).
//
// The trampoline (`deferred_natives::dispatch_trampoline_raw`) reads the
// CallbackId from WAMR's `attachment` slot and looks up the entry here.
// Signature is stored alongside the closure so the trampoline can decode
// the raw u64 slot array without a second registry.
//
// Process-global to match `deferred_natives::DEFERRED` — the underlying
// WAMR runtime is itself a process singleton, and native symbols are
// registered against that singleton. A per-runtime dispatch table would
// only muddy that.
//
// Concurrency model: `RwLock` because the read side (trampoline) runs
// on every guest call to a registered native, while the write side
// (registration) is rare and single-shot. Reads clone the `Arc<dyn Fn>`
// + signature out and drop the guard BEFORE invoking the closure — the
// closure must be free to reenter `dispatch_install` (unusual but
// well-defined) without deadlocking.
// -----------------------------------------------------------------------------

pub(crate) mod dispatch {
    use crate::{CallbackId, NativeSignature, WamrError, WamrValue};
    use std::collections::HashMap;
    use std::sync::{Arc, LazyLock, RwLock};

    /// Public shape of a host closure the dispatch table can hold.
    /// `Send + Sync` because WAMR may invoke on any OS thread (tokio
    /// worker migration); `'static` because entries outlive individual
    /// calls.
    pub type HostCallback =
        Arc<dyn Fn(&[WamrValue]) -> Result<Vec<WamrValue>, WamrError> + Send + Sync + 'static>;

    /// One dispatch entry. `Clone` because `get()` clones the entry out
    /// under the read lock and hands the clone to the trampoline; only
    /// the `Arc` refcount bumps — the closure itself is not deep-copied.
    ///
    /// Fields are read exclusively from the wamr-gated trampoline;
    /// skeleton builds retain them (for identical shape) but never
    /// touch them, hence the conditional `dead_code` allow.
    #[derive(Clone)]
    #[cfg_attr(not(feature = "wamr"), allow(dead_code))]
    pub(crate) struct Entry {
        pub(crate) signature: NativeSignature,
        pub(crate) callback: HostCallback,
    }

    static TABLE: LazyLock<RwLock<HashMap<CallbackId, Entry>>> =
        LazyLock::new(|| RwLock::new(HashMap::new()));

    /// Install (or replace) the entry for `id`.
    pub(crate) fn install(id: CallbackId, sig: NativeSignature, cb: HostCallback) {
        let mut g = TABLE.write().expect("dispatch table poisoned");
        g.insert(
            id,
            Entry {
                signature: sig,
                callback: cb,
            },
        );
    }

    /// Remove the entry for `id`. Returns whether an entry existed.
    pub(crate) fn remove(id: CallbackId) -> bool {
        let mut g = TABLE.write().expect("dispatch table poisoned");
        g.remove(&id).is_some()
    }

    /// Clone out the entry for `id`, if any. Drops the lock before
    /// returning — the trampoline invokes the callback WITHOUT holding
    /// the dispatch lock, so reentrant register/lookup is safe.
    ///
    /// Only called from the wamr-gated trampoline; skeleton builds
    /// retain the fn for identical shape but never call it.
    #[cfg_attr(not(feature = "wamr"), allow(dead_code))]
    pub(crate) fn get(id: CallbackId) -> Option<Entry> {
        TABLE
            .read()
            .expect("dispatch table poisoned")
            .get(&id)
            .cloned()
    }

    #[cfg(test)]
    pub(crate) fn clear_for_tests() {
        TABLE.write().expect("dispatch table poisoned").clear();
    }

    #[cfg(test)]
    pub(crate) fn contains(id: CallbackId) -> bool {
        TABLE
            .read()
            .expect("dispatch table poisoned")
            .contains_key(&id)
    }

    #[cfg(test)]
    pub(crate) fn len() -> usize {
        TABLE.read().expect("dispatch table poisoned").len()
    }
}
