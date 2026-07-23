//! Extern C imports declared by the guest, resolved by the host at
//! instantiation time to a Java / native / JS implementation of the
//! `wasmcm:host/core-engine` interface.
//!
//! Each `host_*` name mirrors a WIT primitive in
//! `wit/core-engine.wit`. The guest reaches for these through
//! [`crate::host_engine::HostEngineWasm`], which turns
//! Rust-idiomatic [`wasmcm_host_api::HostEngine`] calls into raw
//! `(u32, u32)` argument tuples over this ABI.
//!
//! # Wire encoding
//!
//! Complex arguments (byte slices, string slices, lists of values)
//! travel through *scratch pointers*: the guest allocates the buffer
//! on its dispatch stack, writes the encoded bytes, then hands the
//! host `(ptr, len)`. The host reads them via [`host_scratch_read_*`]
//! or directly through its embedder's memory-view API. Return values
//! that are themselves buffers arrive the same way — the host
//! allocates on its side, writes into guest memory using
//! [`host_scratch_write_*`] (or a memory view), and returns
//! `(ptr, len)`.
//!
//! Handles are encoded as `u64` verbatim: `(generation << 32) | slot`,
//! matching [`wasmcm_host_api::handle::Handle::to_raw`]. The value `0`
//! is reserved for "null" / "missing"; every real handle has a
//! non-zero raw encoding thanks to the reserved slot 0 in
//! [`wasmcm_host_api::handle::HandleTable::insert`].
//!
//! # Error encoding
//!
//! Each fallible primitive returns two words: an outcome tag and a
//! payload. The outcome tag is `0` on success, `1..=8` for each
//! [`wasmcm_host_api::Error`] arm, and `9` for a trap (with the trap
//! code carried as a further word). The payload is a `(ptr, len)`
//! pointing at a UTF-8 message when the arm carries a string, or
//! packed value bits when it doesn't.
//!
//! Adapters implement these on their side; onboarding docs list every
//! signature in [`docs/engine-onboarding.md`](../../../docs/engine-onboarding.md).

#![allow(
    clippy::too_many_arguments,
    // Each host_* extern is documented globally via the ABI section
    // in `docs/engine-onboarding.md`. Item-level docs would just be
    // one-line paraphrases that drift over time; the ABI doc is the
    // source of truth.
    missing_docs,
)]

// -----------------------------------------------------------------------------
// Success/error tag words. Kept as a stable u32 wire so the Java /
// JS bridging code has a fixed enum to switch on.
// -----------------------------------------------------------------------------

/// Result tag: success.
pub const HOST_OK: u32 = 0;
/// Result tag: `Error::Malformed`.
pub const HOST_ERR_MALFORMED: u32 = 1;
/// Result tag: `Error::Invalid`.
pub const HOST_ERR_INVALID: u32 = 2;
/// Result tag: `Error::Unlinkable`.
pub const HOST_ERR_UNLINKABLE: u32 = 3;
/// Result tag: `Error::Uninstantiable`.
pub const HOST_ERR_UNINSTANTIABLE: u32 = 4;
/// Result tag: `Error::Compile`.
pub const HOST_ERR_COMPILE: u32 = 5;
/// Result tag: `Error::Trap` (see `HOST_TRAP_*`).
pub const HOST_ERR_TRAP: u32 = 6;
/// Result tag: `Error::UnsupportedFeature`.
pub const HOST_ERR_UNSUPPORTED: u32 = 7;
/// Result tag: `Error::InvalidHandle`.
pub const HOST_ERR_INVALID_HANDLE: u32 = 8;
/// Result tag: `Error::Io`.
pub const HOST_ERR_IO: u32 = 9;

/// Trap subtag: `TrapCode::Unreachable`.
pub const HOST_TRAP_UNREACHABLE: u32 = 0;
/// Trap subtag: `TrapCode::MemoryOutOfBounds`.
pub const HOST_TRAP_MEMORY_OUT_OF_BOUNDS: u32 = 1;
/// Trap subtag: `TrapCode::TableOutOfBounds`.
pub const HOST_TRAP_TABLE_OUT_OF_BOUNDS: u32 = 2;
/// Trap subtag: `TrapCode::IndirectCallTypeMismatch`.
pub const HOST_TRAP_INDIRECT_CALL_TYPE_MISMATCH: u32 = 3;
/// Trap subtag: `TrapCode::IntegerDivideByZero`.
pub const HOST_TRAP_INTEGER_DIVIDE_BY_ZERO: u32 = 4;
/// Trap subtag: `TrapCode::IntegerOverflow`.
pub const HOST_TRAP_INTEGER_OVERFLOW: u32 = 5;
/// Trap subtag: `TrapCode::InvalidConversionToInteger`.
pub const HOST_TRAP_INVALID_CONVERSION_TO_INTEGER: u32 = 6;
/// Trap subtag: `TrapCode::NullReference`.
pub const HOST_TRAP_NULL_REFERENCE: u32 = 7;
/// Trap subtag: `TrapCode::CastFailure`.
pub const HOST_TRAP_CAST_FAILURE: u32 = 8;
/// Trap subtag: `TrapCode::StackOverflow`.
pub const HOST_TRAP_STACK_OVERFLOW: u32 = 9;
/// Trap subtag: `TrapCode::Interrupted`.
pub const HOST_TRAP_INTERRUPTED: u32 = 10;
/// Trap subtag: `TrapCode::Other(_)`.
pub const HOST_TRAP_OTHER: u32 = 11;

// -----------------------------------------------------------------------------
// Encoded value discriminators, matching the dispatcher-frame v1
// per-type layout.
// -----------------------------------------------------------------------------

/// Encoded ValType: `i32`.
pub const HOST_VT_I32: u32 = 0;
/// Encoded ValType: `i64`.
pub const HOST_VT_I64: u32 = 1;
/// Encoded ValType: `f32`.
pub const HOST_VT_F32: u32 = 2;
/// Encoded ValType: `f64`.
pub const HOST_VT_F64: u32 = 3;
/// Encoded ValType: `v128`.
pub const HOST_VT_V128: u32 = 4;
/// Encoded ValType: `funcref`.
pub const HOST_VT_FUNCREF: u32 = 5;
/// Encoded ValType: `externref`.
pub const HOST_VT_EXTERNREF: u32 = 6;

// -----------------------------------------------------------------------------
// The extern imports themselves. All live in `env`; each Wasm engine
// looks up the imports by name.
//
// SAFETY: every function here is a foreign function. Calling requires
// `unsafe`. The wrappers in `host_engine.rs` are the only supported
// call sites; hand-written call-sites must respect the wire encoding
// documented in `docs/engine-onboarding.md`.
// -----------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "env")]
extern "C" {
    // ---- Capabilities / modules ------------------------------------
    pub fn host_engine_capabilities() -> u64;
    pub fn host_compile(bytes_ptr: u32, bytes_len: u32, out_err_ptr: u32) -> u64;
    // ---- Instances -------------------------------------------------
    pub fn host_instantiate(
        module_handle: u64,
        imports_frame_ptr: u32,
        imports_frame_len: u32,
        out_err_ptr: u32,
    ) -> u64;
    pub fn host_instance_export_func(
        instance_handle: u64,
        name_ptr: u32,
        name_len: u32,
        out_err_ptr: u32,
    ) -> u64;
    pub fn host_instance_export_memory(
        instance_handle: u64,
        name_ptr: u32,
        name_len: u32,
        out_err_ptr: u32,
    ) -> u64;
    pub fn host_instance_export_table(
        instance_handle: u64,
        name_ptr: u32,
        name_len: u32,
        out_err_ptr: u32,
    ) -> u64;
    pub fn host_instance_export_global(
        instance_handle: u64,
        name_ptr: u32,
        name_len: u32,
        out_err_ptr: u32,
    ) -> u64;
    // ---- Functions -------------------------------------------------
    /// Writes the func-type into `out_ptr` as:
    /// `u32 params_len | u32 results_len | [u8 param_types...] | [u8 result_types...]`
    /// The buffer must be large enough — call [`host_func_type_size`]
    /// first if unsure.
    pub fn host_func_type_of(func_handle: u64, out_ptr: u32, out_cap: u32) -> u32;
    /// Bytes needed to hold a serialised func-type for [`host_func_type_of`].
    pub fn host_func_type_size(func_handle: u64) -> u32;
    /// Invoke a core func. Args and results are encoded as flat value
    /// arrays: `u32 count | [{u32 tag, u128 payload}; count]`.
    /// Returns `(result_ptr << 32) | result_tag_word`.
    pub fn host_call(
        func_handle: u64,
        args_frame_ptr: u32,
        args_frame_len: u32,
        out_result_ptr_ptr: u32,
        out_result_len_ptr: u32,
        out_err_ptr: u32,
    ) -> u32;
    // ---- Memory ----------------------------------------------------
    pub fn host_memory_type_of(memory_handle: u64, out_ptr: u32);
    pub fn host_memory_size_pages(memory_handle: u64) -> u64;
    pub fn host_memory_grow(memory_handle: u64, delta_pages: u64, out_err_ptr: u32) -> u64;
    pub fn host_memory_read(
        memory_handle: u64,
        offset: u64,
        length: u64,
        dest_ptr: u32,
        out_err_ptr: u32,
    ) -> u32;
    pub fn host_memory_write(
        memory_handle: u64,
        offset: u64,
        src_ptr: u32,
        length: u64,
        out_err_ptr: u32,
    ) -> u32;
    pub fn host_memory_read_u8(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u32;
    pub fn host_memory_read_u16(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u32;
    pub fn host_memory_read_u32(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u32;
    pub fn host_memory_read_u64(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u64;
    pub fn host_memory_read_f32(memory_handle: u64, offset: u64, out_err_ptr: u32) -> f32;
    pub fn host_memory_read_f64(memory_handle: u64, offset: u64, out_err_ptr: u32) -> f64;
    pub fn host_memory_write_u8(memory_handle: u64, offset: u64, v: u32, out_err_ptr: u32) -> u32;
    pub fn host_memory_write_u16(memory_handle: u64, offset: u64, v: u32, out_err_ptr: u32) -> u32;
    pub fn host_memory_write_u32(memory_handle: u64, offset: u64, v: u32, out_err_ptr: u32) -> u32;
    pub fn host_memory_write_u64(memory_handle: u64, offset: u64, v: u64, out_err_ptr: u32) -> u32;
    pub fn host_memory_write_f32(memory_handle: u64, offset: u64, v: f32, out_err_ptr: u32) -> u32;
    pub fn host_memory_write_f64(memory_handle: u64, offset: u64, v: f64, out_err_ptr: u32) -> u32;
    // ---- Tables ----------------------------------------------------
    pub fn host_table_type_of(table_handle: u64, out_ptr: u32);
    pub fn host_table_size(table_handle: u64) -> u32;
    pub fn host_table_grow(
        table_handle: u64,
        delta: u32,
        init_tag: u32,
        init_payload_lo: u64,
        init_payload_hi: u64,
        out_err_ptr: u32,
    ) -> u32;
    pub fn host_table_get(
        table_handle: u64,
        index: u32,
        out_val_ptr: u32,
        out_err_ptr: u32,
    ) -> u32;
    pub fn host_table_set(
        table_handle: u64,
        index: u32,
        val_tag: u32,
        val_payload_lo: u64,
        val_payload_hi: u64,
        out_err_ptr: u32,
    ) -> u32;
    // ---- Globals ---------------------------------------------------
    pub fn host_global_type_of(global_handle: u64) -> u64;
    pub fn host_global_get(global_handle: u64, out_val_ptr: u32);
    pub fn host_global_set(
        global_handle: u64,
        val_tag: u32,
        val_payload_lo: u64,
        val_payload_hi: u64,
        out_err_ptr: u32,
    ) -> u32;
    // ---- Resource release -----------------------------------------
    pub fn host_release_module(module_handle: u64, out_err_ptr: u32) -> u32;
    pub fn host_release_instance(instance_handle: u64, out_err_ptr: u32) -> u32;
    pub fn host_release_func(func_handle: u64, out_err_ptr: u32) -> u32;
    pub fn host_release_memory(memory_handle: u64, out_err_ptr: u32) -> u32;
    pub fn host_release_table(table_handle: u64, out_err_ptr: u32) -> u32;
    pub fn host_release_global(global_handle: u64, out_err_ptr: u32) -> u32;
    // ---- Module introspection -------------------------------------
    //
    // Wall 9: variable-length import/export descriptor codec.
    //
    // The count externs return the number of rows a module declares.
    // The `_at` externs use a **write-if-fits / always-return-needed**
    // contract so the guest can size the scratch buffer in one probe
    // call plus one real call:
    //   1. Guest calls `host_module_{import,export}_at(m, i, 0, 0)` to
    //      learn the exact byte length of the descriptor.
    //   2. Guest allocates that many bytes on dispatch scratch, then
    //      calls `host_module_{import,export}_at(m, i, ptr, cap)` a
    //      second time with `cap == needed`. The host writes the
    //      descriptor and returns the same `needed` value.
    // Passing `out_cap < needed` skips the write and still returns the
    // needed size. Passing a bogus module handle returns `0`.
    //
    // Import descriptor wire layout (all little-endian, no padding):
    //   u32 mod_len       - bytes of module-name UTF-8
    //   u32 name_len      - bytes of item-name UTF-8
    //   u32 kind          - HOST_ETK_* discriminant (below)
    //   u32 payload_len   - bytes of the kind-specific payload
    //   u8[mod_len]       - module-name bytes
    //   u8[name_len]      - item-name bytes
    //   u8[payload_len]   - kind-specific payload (see below)
    //
    // Export descriptor wire layout: identical minus the mod_len row
    // (exports have no module namespace):
    //   u32 name_len
    //   u32 kind
    //   u32 payload_len
    //   u8[name_len]
    //   u8[payload_len]
    //
    // Payload layout per kind:
    //   Func   (HOST_ETK_FUNC=1):
    //     u32 params_len
    //     u32 results_len
    //     u8[params_len]   - each = HOST_VT_* tag
    //     u8[results_len]  - each = HOST_VT_* tag
    //   Memory (HOST_ETK_MEMORY=2), 19 bytes:
    //     u64 min_pages
    //     u64 max_pages
    //     u8  has_max
    //     u8  shared
    //     u8  is64
    //   Table  (HOST_ETK_TABLE=3), 10 bytes:
    //     u8  element_tag  - HOST_VT_* tag
    //     u8  has_max
    //     u32 min
    //     u32 max
    //   Global (HOST_ETK_GLOBAL=4), 2 bytes:
    //     u8 content_tag   - HOST_VT_* tag
    //     u8 mutable

    /// Number of imports on a compiled module.
    pub fn host_module_imports_count(module_handle: u64) -> u32;
    /// Number of exports on a compiled module.
    pub fn host_module_exports_count(module_handle: u64) -> u32;
    /// Encode the `i`th import descriptor. See the wire-layout comment
    /// above. Returns the number of bytes needed; writes iff `out_cap`
    /// >= that number and `out_ptr` != 0.
    pub fn host_module_import_at(module_handle: u64, index: u32, out_ptr: u32, out_cap: u32) -> u32;
    /// Encode the `i`th export descriptor.
    pub fn host_module_export_at(module_handle: u64, index: u32, out_ptr: u32, out_cap: u32) -> u32;

    // ---- Wall 2: host-provider callback dispatch --------------------
    //
    // `wasmcm_host_call` is the *inverse* of the `host_*` primitives
    // above: instead of the guest asking the host to run a core-Wasm
    // primitive, the guest asks the host to fulfil a call into a
    // component-level import whose satisfier lives outside the guest
    // (the JVM sandwich's HostCallbackDispatcher, wall 3). See
    // `ImportedInstance::HostCallback` in `wasmcm-runtime` for the
    // runtime-side type; the guest's
    // `wasmcm_instantiate_with_imports_v2` builds a closure that
    // captures a `provider_handle` and, when the runtime eventually
    // dispatches through it, marshals args into the `args_frame_ptr`
    // buffer and invokes this extern.
    //
    // Wire encoding is the same value-frame layout the `host_call`
    // primitive uses (`u32 count | { u32 tag, u32 pad, u64 lo, u64 hi }
    // * count`), so a host that already implements `host_call` can
    // share its codec.
    //
    // Return: `HOST_OK` on success (results written to
    // `out_results_ptr` / `out_results_len_ptr` — the host allocates
    // scratch via `wasmcm_alloc` on the guest side and hands back the
    // pointer + length pair, then the guest frees it after decoding).
    // Any non-OK tag surfaces through `out_err_ptr` per the standard
    // error protocol.

    /// Invoke a host-registered callback dispatcher for a
    /// component-level import.
    ///
    /// Parameters mirror the Java-side `HostCallbackDispatcher`
    /// interface Wall 3 lands: `provider_handle` names which
    /// registered dispatcher; `func_idx` names which function slot
    /// inside the interface (0-based, bounded by the `num_funcs` the
    /// provider advertised at registration); `args_frame_ptr` /
    /// `args_frame_len` carry the argument frame in the same layout
    /// `host_call` uses.
    pub fn wasmcm_host_call(
        provider_handle: u32,
        func_idx: u32,
        args_frame_ptr: u32,
        args_frame_len: u32,
        out_results_ptr: u32,
        out_results_len_ptr: u32,
        out_err_ptr: u32,
    ) -> u32;

    // ---- Wall 8: guest-supplied host-func synthesis ----------------
    //
    // Symmetric bridge to `wasmcm_host_call` on the *inverse* wire:
    // instead of the guest asking the host to invoke a component-level
    // import, the guest asks the host to *materialise* a real
    // core-engine `FuncHandle` whose body trampolines back into the
    // guest (via the `wasmcm_dispatch_host_func` export). The runtime
    // reaches for this whenever it needs to satisfy a canon-lower ⇒
    // HostCallback bridge — see `Runtime::mint_host_callback_handle`
    // in `wasmcm-runtime` for the caller.
    //
    // Wire encoding of the func-type blob mirrors the one
    // `host_func_type_of` writes:
    //   u32 params_len | u32 results_len
    //     | u8[params_len]  (each = HOST_VT_* tag)
    //     | u8[results_len]
    //
    // `callback_id` is a guest-assigned non-zero id the host stashes
    // verbatim and hands back on every subsequent
    // `wasmcm_dispatch_host_func` invocation. The guest looks the id
    // up in its host-func registry.
    /// Ask the host to synthesise a core-engine func handle backed by
    /// the guest closure with id `callback_id`. Returns the raw
    /// [`FuncHandle`] as a `u64` on success; `0` and an error tag on
    /// failure.
    pub fn host_create_host_func(
        callback_id: u64,
        ty_ptr: u32,
        ty_len: u32,
        out_err_ptr: u32,
    ) -> u64;

    // ---- Wall 8: imports-aware instantiate ------------------------
    //
    // Extended `host_instantiate` that accepts a non-empty imports
    // payload naming (module, name, binding-kind, handle) rows. Used
    // by `HostEngineWasm::instantiate` whenever the runtime hands in
    // an `ExternBinding::CoreFunc` (from canon-lower synthesis) or a
    // by-handle Memory/Table/Global. The plain `host_instantiate`
    // extern remains the empty-imports fast path.
    //
    // Frame layout (each row is 32 bytes, aligned to 8 for the tail
    // `u64` handle):
    //   u32 count
    //   [ u32 mod_ptr, u32 mod_len,
    //     u32 name_ptr, u32 name_len,
    //     u32 kind, u32 pad,
    //     u64 handle_raw ] * count
    //
    // Kind values:
    //   1 = CoreFunc, 2 = Memory, 3 = Table, 4 = Global
    /// Instantiate a compiled module with imports supplied by the
    /// guest. See the wire layout above.
    pub fn host_instantiate_with_imports(
        module_handle: u64,
        imports_frame_ptr: u32,
        imports_frame_len: u32,
        out_err_ptr: u32,
    ) -> u64;
}

// -----------------------------------------------------------------------------
// Extern-binding kinds, matching the `host_instantiate_with_imports`
// row wire layout above.
// -----------------------------------------------------------------------------

/// Extern-binding kind: core-engine func handle.
pub const HOST_EBK_CORE_FUNC: u32 = 1;
/// Extern-binding kind: memory handle.
pub const HOST_EBK_MEMORY: u32 = 2;
/// Extern-binding kind: table handle.
pub const HOST_EBK_TABLE: u32 = 3;
/// Extern-binding kind: global handle.
pub const HOST_EBK_GLOBAL: u32 = 4;

// -----------------------------------------------------------------------------
// Extern-type kinds, matching the Wall 9 import/export descriptor wire
// layout above. Values reuse the extern-binding numbering deliberately —
// both discriminate over the same four core-Wasm extern kinds.
// -----------------------------------------------------------------------------

/// Extern-type kind: function.
pub const HOST_ETK_FUNC: u32 = 1;
/// Extern-type kind: memory.
pub const HOST_ETK_MEMORY: u32 = 2;
/// Extern-type kind: table.
pub const HOST_ETK_TABLE: u32 = 3;
/// Extern-type kind: global.
pub const HOST_ETK_GLOBAL: u32 = 4;

// -----------------------------------------------------------------------------
// Non-wasm32 stubs.
//
// A `cargo check`/test build for the host machine still needs symbols
// with the same signatures so the crate compiles for `cargo test`
// (workspace-wide) and for the `#[cfg(test)]` unit tests in
// `host_engine`. On non-wasm targets these panic — the crate only makes
// sense when linked into a wasm module.
// -----------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod host_stubs {
    #![allow(missing_docs, clippy::missing_safety_doc)]
    // Non-wasm32 host build: we only need the symbols to name-resolve
    // for downstream `use host_imports::host_*` calls. Skip
    // `#[no_mangle]` / `extern "C"` — nothing on the host machine
    // links against them, and marking them mangled avoids a chance of
    // symbol-clash inside the workspace cdylib target.
    macro_rules! stub {
        ( $( fn $name:ident ( $( $arg:ident : $ty:ty ),* $(,)? ) -> $ret:ty );* $(;)? ) => {
            $(
                pub unsafe fn $name($( $arg : $ty ),*) -> $ret {
                    let _ = ( $( $arg, )* );
                    unimplemented!(concat!("host stub `", stringify!($name), "` invoked outside wasm32"))
                }
            )*
        };
    }

    stub! {
        fn host_engine_capabilities() -> u64;
        fn host_compile(bytes_ptr: u32, bytes_len: u32, out_err_ptr: u32) -> u64;
        fn host_instantiate(module_handle: u64, imports_frame_ptr: u32, imports_frame_len: u32, out_err_ptr: u32) -> u64;
        fn host_instance_export_func(instance_handle: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32) -> u64;
        fn host_instance_export_memory(instance_handle: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32) -> u64;
        fn host_instance_export_table(instance_handle: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32) -> u64;
        fn host_instance_export_global(instance_handle: u64, name_ptr: u32, name_len: u32, out_err_ptr: u32) -> u64;
        fn host_func_type_of(func_handle: u64, out_ptr: u32, out_cap: u32) -> u32;
        fn host_func_type_size(func_handle: u64) -> u32;
        fn host_call(func_handle: u64, args_frame_ptr: u32, args_frame_len: u32, out_result_ptr_ptr: u32, out_result_len_ptr: u32, out_err_ptr: u32) -> u32;
        fn host_memory_type_of(memory_handle: u64, out_ptr: u32) -> ();
        fn host_memory_size_pages(memory_handle: u64) -> u64;
        fn host_memory_grow(memory_handle: u64, delta_pages: u64, out_err_ptr: u32) -> u64;
        fn host_memory_read(memory_handle: u64, offset: u64, length: u64, dest_ptr: u32, out_err_ptr: u32) -> u32;
        fn host_memory_write(memory_handle: u64, offset: u64, src_ptr: u32, length: u64, out_err_ptr: u32) -> u32;
        fn host_memory_read_u8(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u32;
        fn host_memory_read_u16(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u32;
        fn host_memory_read_u32(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u32;
        fn host_memory_read_u64(memory_handle: u64, offset: u64, out_err_ptr: u32) -> u64;
        fn host_memory_read_f32(memory_handle: u64, offset: u64, out_err_ptr: u32) -> f32;
        fn host_memory_read_f64(memory_handle: u64, offset: u64, out_err_ptr: u32) -> f64;
        fn host_memory_write_u8(memory_handle: u64, offset: u64, v: u32, out_err_ptr: u32) -> u32;
        fn host_memory_write_u16(memory_handle: u64, offset: u64, v: u32, out_err_ptr: u32) -> u32;
        fn host_memory_write_u32(memory_handle: u64, offset: u64, v: u32, out_err_ptr: u32) -> u32;
        fn host_memory_write_u64(memory_handle: u64, offset: u64, v: u64, out_err_ptr: u32) -> u32;
        fn host_memory_write_f32(memory_handle: u64, offset: u64, v: f32, out_err_ptr: u32) -> u32;
        fn host_memory_write_f64(memory_handle: u64, offset: u64, v: f64, out_err_ptr: u32) -> u32;
        fn host_table_type_of(table_handle: u64, out_ptr: u32) -> ();
        fn host_table_size(table_handle: u64) -> u32;
        fn host_table_grow(table_handle: u64, delta: u32, init_tag: u32, init_payload_lo: u64, init_payload_hi: u64, out_err_ptr: u32) -> u32;
        fn host_table_get(table_handle: u64, index: u32, out_val_ptr: u32, out_err_ptr: u32) -> u32;
        fn host_table_set(table_handle: u64, index: u32, val_tag: u32, val_payload_lo: u64, val_payload_hi: u64, out_err_ptr: u32) -> u32;
        fn host_global_type_of(global_handle: u64) -> u64;
        fn host_global_get(global_handle: u64, out_val_ptr: u32) -> ();
        fn host_global_set(global_handle: u64, val_tag: u32, val_payload_lo: u64, val_payload_hi: u64, out_err_ptr: u32) -> u32;
        fn host_release_module(module_handle: u64, out_err_ptr: u32) -> u32;
        fn host_release_instance(instance_handle: u64, out_err_ptr: u32) -> u32;
        fn host_release_func(func_handle: u64, out_err_ptr: u32) -> u32;
        fn host_release_memory(memory_handle: u64, out_err_ptr: u32) -> u32;
        fn host_release_table(table_handle: u64, out_err_ptr: u32) -> u32;
        fn host_release_global(global_handle: u64, out_err_ptr: u32) -> u32;
        fn host_module_imports_count(module_handle: u64) -> u32;
        fn host_module_exports_count(module_handle: u64) -> u32;
        fn host_module_import_at(module_handle: u64, index: u32, out_ptr: u32, out_cap: u32) -> u32;
        fn host_module_export_at(module_handle: u64, index: u32, out_ptr: u32, out_cap: u32) -> u32;
        fn wasmcm_host_call(
            provider_handle: u32,
            func_idx: u32,
            args_frame_ptr: u32,
            args_frame_len: u32,
            out_results_ptr: u32,
            out_results_len_ptr: u32,
            out_err_ptr: u32,
        ) -> u32;
        fn host_create_host_func(
            callback_id: u64,
            ty_ptr: u32,
            ty_len: u32,
            out_err_ptr: u32,
        ) -> u64;
        fn host_instantiate_with_imports(
            module_handle: u64,
            imports_frame_ptr: u32,
            imports_frame_len: u32,
            out_err_ptr: u32,
        ) -> u64;
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use host_stubs::*;
