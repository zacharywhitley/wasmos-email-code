//! Raw `wamr-sys` FFI helpers for the C API surface that
//! `wamr-rust-sdk` does not wrap today (ADR-013 Blocker 1, path b).
//!
//! ## Layout
//!
//! The helpers are grouped into modules by concern:
//!
//! | mod          | C symbols wrapped                                                                                    |
//! |--------------|------------------------------------------------------------------------------------------------------|
//! | (top-level)  | `wasm_runtime_addr_app_to_native`, `wasm_runtime_validate_app_addr` — the memory-bulk path            |
//! | [`addr`]     | pointer translation between guest and host address spaces                                             |
//! | [`reflection`] | `wasm_runtime_get_import_count`/`_type`, `wasm_runtime_get_export_count`/`_type`, `wasm_func_get_*` |
//! | [`table`]    | table ops — mostly stubs; the v1.0.0 `wamr-sys` tag has no `wasm_table_inst_t` surface                |
//! | [`global`]   | global ops — same status as [`table`]                                                                 |
//! | [`native`]   | `wasm_runtime_register_natives` / `wasm_runtime_unregister_natives` for the dispatcher-pool           |
//!
//! ## Feature gating
//!
//! Every helper takes a `wasm_module_inst_t` (or `wasm_module_t` /
//! `wasm_function_inst_t`) raw pointer — no ownership assumptions;
//! callers must hold the parent SDK handle alive across the call.
//!
//! Feature-gated on `wamr`; every function returns
//! [`FfiError::NotBuilt`] under the default build so consumers can
//! still typecheck without dragging in WAMR's C sources.
//!
//! ## What's NOT in the v1.0.0 `wamr-sys` tag
//!
//! The pinned `wamr-rust-sdk = { tag = "v1.0.0" }` bundles the WAMR
//! source tree at commit `d8e1219…` (July 2024), whose `wasm_export.h`
//! predates the memory-instance / table-instance / global-instance
//! embedder-side accessors. The list below matches the ADR-013
//! Blocker-1 symbol table one-for-one and is grep-able from
//! [`upstream_status`]:
//!
//! - `wasm_runtime_get_memory` / `_get_default_memory` — added
//!   post-v1.0.0 upstream (`bytecodealliance/wasm-micro-runtime` HEAD).
//! - `wasm_memory_get_cur_page_count`, `wasm_memory_get_max_page_count`,
//!   `wasm_memory_get_bytes_per_page`, `wasm_memory_get_base_address`,
//!   `wasm_memory_enlarge` — added post-v1.0.0 upstream.
//! - `wasm_runtime_get_export_table_inst`, `wasm_runtime_get_export_global_inst`
//!   — added post-v1.0.0 upstream.
//! - `wasm_runtime_enlarge_memory` (shortcut) — added post-v1.0.0 upstream.
//! - `wasm_table_get_func_inst` — added post-v1.0.0 upstream.
//! - `wasm_memory_inst_t`, `wasm_table_inst_t`, `wasm_global_inst_t`
//!   type definitions — declared post-v1.0.0 upstream.
//! - The detailed-type union arms on `wasm_import_type` /
//!   `wasm_export_type` — not present at any upstream version yet.
//!
//! Genuine WAMR-embedder-API gaps (missing at every upstream version,
//! not merely v1.0.0):
//!
//! - `wasm_table_set` / `wasm_table_grow` — the wasm-c-api variants
//!   log "not supported by host"; `wasm_export.h` has no equivalent.
//! - `wasm_global_set` — no dedicated setter; embedders are expected
//!   to write through `wasm_global_inst_t.global_data` directly.
//!
//! For every op whose C symbol is genuinely absent (not merely missing
//! a Rust binding), the wrapper returns [`FfiError::WamrCall`] naming
//! the specific symbol. Callers surface that as
//! `Error::UnsupportedFeature` at the WIT boundary. See ADR-013
//! Blocker 1, [`upstream_status`], and the crate `README.md` follow-up
//! table.

#![allow(clippy::missing_errors_doc)] // errors are uniform + module-level.

// ---------------------------------------------------------------------------
// mod upstream_status — single source of truth for Blocker-1 symbol gaps
// ---------------------------------------------------------------------------

/// Human-readable status of each upstream WAMR C symbol the
/// [`crate::WamrEngine`] would need to fill in the [`HostEngine`]
/// methods that currently return `UnsupportedFeature`.
///
/// Kept as `pub const &'static str` so the surrounding lib.rs
/// diagnostics can reference each entry by name (grep-able) and unit
/// tests can lock the wording without re-parsing free text.
///
/// The **legend** in each entry is:
/// - `SDK-GAP`: the C symbol exists upstream but the pinned
///   `wamr-sys = { tag = "v1.0.0" }` snapshot predates it — a version
///   bump (via a `[patch]` on the workspace root `Cargo.toml`) unblocks it.
/// - `SDK-ACCESSOR-GAP`: the C symbol IS in v1.0.0, but the SDK's
///   Rust wrapper doesn't expose the raw pointer we need to reach it.
/// - `WAMR-DESIGN`: the operation is intentionally not exposed by
///   WAMR's embedder API — maintainers have publicly declined it and
///   point at a guest-side workaround.  Filing a "please add this"
///   upstream PR would be rejected.  See
///   `docs/wamr-table-mutation-upstream-gap.md`.
/// - `WAMR-GAP`: the WAMR embedder API (`wasm_export.h`) does not
///   expose this operation at any upstream version, but no explicit
///   refusal is on record — an upstream contribution is at least
///   plausible.  Pre-flight with the maintainers before writing code.
///
/// [`HostEngine`]: wasmcm_host_api::HostEngine
pub mod upstream_status {
    /// `HostEngine::instance_export_table`.
    pub const INSTANCE_EXPORT_TABLE: &str = "WIRED (wamr-sys v1.1.0): \
        wasm_runtime_get_export_table_inst(inst, name, *wasm_table_inst_t) -> bool. \
        Live in HostEngine::instance_export_table + table_type_of + table_size.";

    /// `HostEngine::instance_export_global`.
    pub const INSTANCE_EXPORT_GLOBAL: &str = "WIRED (wamr-sys v1.1.0): \
        wasm_runtime_get_export_global_inst(inst, name, *wasm_global_inst_t) -> bool. \
        Live in HostEngine::instance_export_global + global_type_of + global_get + global_set.";

    /// `HostEngine::memory_grow`.
    pub const MEMORY_GROW: &str = "WIRED (wamr-sys v1.1.0): \
        wasm_runtime_enlarge_memory(inst, u64_delta) -> bool.  Previous-page-count \
        is snapshotted via ffi::memory_size_pages just before the grow so the \
        trait's ADR-014-documented \"returns size BEFORE growth\" contract holds.";

    /// `HostEngine::memory_size_pages`.
    pub const MEMORY_SIZE_PAGES: &str = "WIRED (wamr-sys v1.1.0): \
        wasm_runtime_addr_app_to_native(inst, 0) yields the native base of the \
        default linear memory; wasm_runtime_get_native_addr_range(inst, base, \
        &start, &end) fills the containing region's inclusive bounds.  Bytes \
        divided by 65536 (WAMR page granularity) is the current page count.  \
        Bypasses the still-internal wasm_get_default_memory / \
        wasm_memory_get_cur_page_count pair — no private-header reach needed.";

    /// `HostEngine::table_grow`.
    pub const TABLE_GROW: &str = "WAMR-DESIGN: WAMR maintainers have publicly \
        declined host-side table-grow for 5+ years (issues #646, #1310, both \
        open + stale-marked with maintainer no-plan statements).  \
        wasm_c_api::wasm_table_grow LOG_WARNINGs and returns false BY DESIGN; \
        wasm_export.h has no equivalent BY DESIGN.  DO NOT file an upstream \
        PR — the maintainer-blessed workaround is a guest-side proxy export \
        (WASM `table.grow` opcode wrapped in an exported func, invoked from \
        the host via `instance_export_func` + `HostEngine::call`).  See \
        docs/wamr-table-mutation-upstream-gap.md for the workaround shape \
        and the maintainer citations.";

    /// `HostEngine::table_get`.
    pub const TABLE_GET: &str = "WIRED (funcref + externref) (wamr-sys v1.1.0): \
        Funcref path: wasm_table_get_func_inst(inst, *wasm_table_inst_t, idx) \
        -> wasm_function_inst_t live for both null (Value::FuncRef(None)) \
        and non-null (materialised as WamrFunctionRef::Sdk via the \
        InstanceHandle carried on WamrTableRef).  Externref path: \
        direct read of tbl.elems[idx] as uintptr_t (workaround for missing \
        upstream `wasm_runtime_get_table_elem`), low-32 extracted as \
        WAMR externref idx, converted via public `wasm_externref_ref2obj` \
        to an opaque object pointer.  Same direct-struct pattern as the \
        freshly-grown-null-slot workaround in \
        docs/wamr-table-grow-null-init-bug.md.  GC ref types still refuse \
        — those need generalized upstream accessors that don't exist yet.";

    /// `HostEngine::table_set`.
    pub const TABLE_SET: &str = "WAMR-DESIGN: same rationale as TABLE_GROW — \
        WAMR maintainers have publicly declined host-side table mutation.  \
        wasm_c_api::wasm_table_set has a partial impl but the wasm-c-api docs \
        explicitly list it under the \"unsupported list\", and the public \
        wasm_table_inst_t struct intentionally hides the elems layout.  DO NOT \
        file an upstream PR — the maintainer-blessed workaround is a \
        guest-side proxy export (WASM `table.set` opcode wrapped in an \
        exported func, invoked from the host via `HostEngine::call`).  See \
        docs/wamr-table-mutation-upstream-gap.md.";

    /// `HostEngine::global_set`.
    pub const GLOBAL_SET: &str = "WIRED (wamr-sys v1.1.0): \
        wasm_runtime_get_export_global_inst + direct write to \
        wasm_global_inst_t.global_data.  Live in HostEngine::global_set for \
        the i32/i64/f32/f64 kinds.  WAMR does not ship a dedicated \
        wasm_global_set at any version; direct-struct mutation is the \
        intended embedder path.";

    /// `HostEngine::instance_export_memory` name-based lookup.
    pub const MULTI_MEMORY: &str = "WAMR-GAP: WAMR (interpreter mode as \
        we build it) does not implement the multi-memory proposal.  \
        `WASM_FEATURE_MULTI_MEMORY` is defined only in the AoT runtime \
        (aot_runtime.h:29) as a feature-flag bit, no interpreter branch \
        implements the corresponding opcodes, and wamr-sys v1.1.0 exposes \
        no `wasm_runtime_get_memory(inst, name)` / `wasm_memory_inst_t` \
        surface at all — only the implicit \"default memory\" reachable \
        through `wasm_runtime_addr_app_to_native(inst, 0)`.  \
        `HostEngine::instance_export_memory` therefore ignores the `name` \
        arg and returns a handle to the default memory unconditionally.  \
        Every guest this workspace ships (adapter-wasm-cm, wasi-p2 crates, \
        the ADR-016 injector's target guests) declares at most one memory, \
        so the behaviour matches the trait contract for those callers.  \
        Multi-memory support requires both (a) a wamr-sys build with \
        multi-memory-capable interpreter branches (upstream WAMR gap — \
        `WAMR_BUILD_MULTI_MEMORY` isn't even a cmake option) AND (b) an \
        embedder-API accessor for named memories.  Both would be sizable \
        upstream contributions.  See smoke \
        `wamr_instance_export_memory_ignores_name_returns_default` in \
        `hosts/wamr-cm/tests/smoke.rs`.";

    /// V128 params / results across the guest→host callback
    /// trampoline (`wamr_dispatch_trampoline` +
    /// `wamr_sig_letter`).
    pub const V128_NATIVE_SYMBOL: &str = "WAMR-GAP: no signature letter \
        for v128 in wamr-sys v1.1.0 (nor upstream HEAD as of the July 2026 \
        fetch).  `common/wasm_native.c::check_symbol_signature` marks it \
        `/* TODO: a v128 parameter */` and returns false for any letter that \
        would name v128.  Unlike the TABLE_GROW / TABLE_SET WAMR-DESIGN \
        entries there's no explicit maintainer refusal on record — no long-\
        lived open issue, no \"won't fix\" statement — so an upstream PR is \
        at least plausible.  The blocker is ABI cost: \
        wasm_runtime_register_natives_raw's `void(exec_env, uint64* args)` \
        convention gives one u64 per param, and v128 needs two.  An additive \
        `_v128_raw` registration variant would preserve backwards-compat.  \
        Pre-flight with the maintainers in a discussion thread before \
        writing code.  Until then wamr_sig_letter refuses V128 cleanly at \
        register-natives time.  Deeper compounding block: WAMR's own \
        `doc/build_wamr.md` states SIMD is \"only supported in AOT mode \
        x86-64 target\".  The classic + fast interpreters gate \
        WASM_OP_SIMD_PREFIX on `WASM_ENABLE_JIT != 0` \
        (interpreter/wasm_interp_classic.c ~line 6361) — without the LLVM-\
        JIT compiled in, `(v128.const)` / `i32x4.*` / any 0xfd-prefixed \
        opcode fails to LOAD with `unsupported opcode fd`.  Enabling the \
        `llvmjit` feature on wamr-sys adds LLVM as a compile-time dep \
        (heavyweight) and unlocks SIMD in both places; short of that, v128 \
        is unreachable on the WAMR backend at any layer.  Locked in by \
        `wamr_simd_module_refused_by_interpreter` in \
        `hosts/wamr-cm/tests/smoke.rs`.  Funcref / externref via native \
        symbols DO work: funcref rides as u32 in an i-slot, externref uses \
        the `r` letter and WAMR converts u32 index ↔ opaque object pointer \
        for us.";

    /// `WamrEngine::Drop` reclaims native-symbol registrations.
    pub const NATIVE_SYMBOL_LIFECYCLE: &str = "WIRED (wamr-sys v1.1.0): \
        wasm_runtime_unregister_natives(module_name, native_symbols) -> bool.  \
        WamrEngine now owns every (module_name CString, per-symbol name / sig \
        CString, NativeSymbol[]) tuple it registers via `instantiate`; on Drop \
        the engine walks that list and calls unregister for each batch before \
        the owned storage falls out of scope.  Prior iterations Box::leaked all \
        four allocations per import; those leaks scaled with test-suite length \
        and could not be reclaimed because wamr-sys did not yet expose the \
        unregister call.";

    /// `HostEngine::func_type_of`.
    pub const FUNC_TYPE_OF: &str = "WIRED (post-a974887): \
        wasm_func_get_param_count / _result_count / _param_types / _result_types \
        via ffi::reflection::function_type; input is the raw \
        wasm_function_inst_t stored on WamrFunctionRef::Sdk (the pre-a974887 \
        SDK accessor gap is bypassed).  Callback arm returns the FuncType \
        cached on the CallbackEntry.  Errors fall back to the empty \
        FuncType placeholder (trait is infallible).";
}

/// Errors returned by the FFI helpers.
#[derive(Debug, thiserror::Error)]
pub enum FfiError {
    /// The crate was built without `--features wamr` — no WAMR C
    /// sources are linked in, so the FFI is unreachable.
    #[error("hosts/wamr-cm built without --features wamr; enable it to reach this surface")]
    NotBuilt,
    /// The underlying WAMR C call returned a null pointer or nonzero
    /// error code — OR the specific C symbol is genuinely absent from
    /// the pinned `wamr-sys` version.
    #[error("WAMR C call {call} failed: {detail}")]
    WamrCall {
        /// The C-symbol name of the call that failed / is missing.
        call: &'static str,
        /// Human-readable detail (may include a WAMR error string).
        detail: String,
    },
    /// Address translation produced an out-of-bounds native pointer or
    /// the callers' offset + length overflowed.
    #[error("out-of-bounds access: offset={offset}, length={length}")]
    OutOfBounds {
        /// Requested byte offset within the module memory.
        offset: u64,
        /// Requested byte length.
        length: u64,
    },
}

// ---------------------------------------------------------------------------
// Memory-bulk helpers (kept at the top level for backward compatibility with
// the callers wired against the M1 scaffold).
// ---------------------------------------------------------------------------

/// Read a `length`-byte slice from module-instance memory into a fresh
/// `Vec<u8>`. Uses [`addr::guest_ptr_to_host_ptr`] to translate the
/// guest offset into a host pointer, then copies out.
///
/// # Safety
///
/// Not `unsafe` in the Rust sense — the internal FFI calls are safely
/// wrapped — but callers must ensure `instance_ptr` is a valid
/// `wasm_module_inst_t` that outlives the call. Under `--features wamr`
/// the caller obtains that pointer via
/// `wamr_rust_sdk::instance::Instance::get_inner_instance()`.
#[cfg(feature = "wamr")]
pub fn memory_read(
    instance_ptr: wamr_sys::wasm_module_inst_t,
    offset: u64,
    length: u64,
) -> Result<Vec<u8>, FfiError> {
    let host = addr::guest_ptr_to_host_ptr(instance_ptr, offset, length)?;
    // SAFETY: `guest_ptr_to_host_ptr` validated the [offset,offset+length)
    // range fell inside the module's app-address space, and returned the
    // corresponding host pointer. `length` fits in `usize` by that check.
    // We copy immediately into an owned Vec; the borrow does not outlive
    // this call, so a subsequent memory growth invalidating `host` is
    // fine.
    let len = length as usize;
    let slice = unsafe { core::slice::from_raw_parts(host, len) };
    Ok(slice.to_vec())
}

/// Default-build stub for [`memory_read`].
#[cfg(not(feature = "wamr"))]
#[allow(unused_variables)]
pub fn memory_read(
    _instance_ptr: *mut core::ffi::c_void,
    _offset: u64,
    _length: u64,
) -> Result<Vec<u8>, FfiError> {
    Err(FfiError::NotBuilt)
}

/// Write bytes into module-instance memory at `offset`. Symmetric to
/// [`memory_read`].
#[cfg(feature = "wamr")]
pub fn memory_write(
    instance_ptr: wamr_sys::wasm_module_inst_t,
    offset: u64,
    bytes: &[u8],
) -> Result<(), FfiError> {
    let host = addr::guest_ptr_to_host_ptr(instance_ptr, offset, bytes.len() as u64)?;
    // SAFETY: same reasoning as `memory_read` — the address has been
    // validated + the write completes within this call.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), host, bytes.len());
    }
    Ok(())
}

/// Default-build stub for [`memory_write`].
#[cfg(not(feature = "wamr"))]
#[allow(unused_variables)]
pub fn memory_write(
    _instance_ptr: *mut core::ffi::c_void,
    _offset: u64,
    _bytes: &[u8],
) -> Result<(), FfiError> {
    Err(FfiError::NotBuilt)
}

/// Return the current linear-memory size in wasm pages (64 KiB each).
///
/// Neither the pinned `wamr-sys` v1.1.0 nor upstream `wasm_export.h`
/// exposes a `wasm_runtime_get_memory_page_count`-shaped accessor for a
/// live module instance — the query side of the memory surface is
/// documented as internal (`wasm_get_default_memory` in
/// `core/iwasm/common/wasm_memory.c`).  Rather than reaching into that
/// private header we synthesize the same answer through two public
/// calls: `wasm_runtime_addr_app_to_native(inst, 0)` yields the native
/// base pointer of the default linear memory, and
/// `wasm_runtime_get_native_addr_range(inst, base, &start, &end)` fills
/// in the containing region's inclusive start / exclusive end pointers.
/// WAMR aligns the app-address space at page-granularity, so
/// `(end - start) / 65536` is the current page count.
///
/// A zero-page memory (or an instance without a default memory —
/// technically valid for a module that declared none) surfaces the base
/// pointer as null; we treat that as `Ok(0)` per the WASM spec's
/// implicit "no memory means zero pages" convention.
///
/// The trait-side caller (`HostEngine::memory_size_pages`) collapses any
/// `Err` to `0` since the trait return is `u64` with no error channel;
/// the richer diagnostic stays available through the FFI helper.
#[cfg(feature = "wamr")]
pub fn memory_size_pages(instance_ptr: wamr_sys::wasm_module_inst_t) -> Result<u64, FfiError> {
    if instance_ptr.is_null() {
        return Err(FfiError::WamrCall {
            call: "wasm_runtime_addr_app_to_native",
            detail: "null instance pointer".into(),
        });
    }
    // SAFETY: extern C; instance_ptr checked non-null.  A module without
    // a default memory returns null here — treated as 0 pages.
    let base = unsafe { wamr_sys::wasm_runtime_addr_app_to_native(instance_ptr, 0) };
    if base.is_null() {
        return Ok(0);
    }
    let mut start: *mut u8 = core::ptr::null_mut();
    let mut end: *mut u8 = core::ptr::null_mut();
    // SAFETY: extern C; `base` is a live pointer into the module's app
    // address space, `start`/`end` are stack-allocated output slots.
    let ok = unsafe {
        wamr_sys::wasm_runtime_get_native_addr_range(
            instance_ptr,
            base.cast::<u8>(),
            &raw mut start,
            &raw mut end,
        )
    };
    if !ok || start.is_null() || end.is_null() {
        return Err(FfiError::WamrCall {
            call: "wasm_runtime_get_native_addr_range",
            detail: "returned false or produced null bounds".into(),
        });
    }
    // Byte span → pages.  WAMR page granularity is fixed at 64 KiB
    // (`DEFAULT_NUM_BYTES_PER_PAGE`); the SDK exposes no runtime
    // accessor for a non-default page size and the upstream tree
    // hard-codes 65536 in every embedder path we care about.
    let bytes = unsafe { end.offset_from(start) } as u64;
    Ok(bytes / 65536)
}

/// Default-build stub for [`memory_size_pages`].
#[cfg(not(feature = "wamr"))]
#[allow(unused_variables)]
pub fn memory_size_pages(_instance_ptr: *mut core::ffi::c_void) -> Result<u64, FfiError> {
    Err(FfiError::NotBuilt)
}

/// Grow the module-instance memory by `delta_pages` pages. Returns the
/// previous size in pages, or an error if the grow failed.
///
/// The v1.0.0 `wamr-sys` tag does not export `wasm_runtime_enlarge_memory`
/// nor the `wasm_memory_enlarge` path — see
/// [`upstream_status::MEMORY_GROW`] and ADR-013 Blocker 1.
#[cfg(feature = "wamr")]
#[allow(unused_variables)]
pub fn memory_grow(
    instance_ptr: wamr_sys::wasm_module_inst_t,
    delta_pages: u64,
) -> Result<u64, FfiError> {
    Err(FfiError::WamrCall {
        call: "wasm_runtime_enlarge_memory",
        detail: upstream_status::MEMORY_GROW.into(),
    })
}

/// Default-build stub for [`memory_grow`].
#[cfg(not(feature = "wamr"))]
#[allow(unused_variables)]
pub fn memory_grow(
    _instance_ptr: *mut core::ffi::c_void,
    _delta_pages: u64,
) -> Result<u64, FfiError> {
    Err(FfiError::NotBuilt)
}

// ---------------------------------------------------------------------------
// mod addr — pointer translation between guest and host address spaces
// ---------------------------------------------------------------------------

/// Address-translation helpers. Every host read/write into WAMR-owned
/// memory must go through here so bounds are validated against the
/// instance's app-address space.
pub mod addr {
    use super::FfiError;

    /// Translate a guest (app) offset + size into a host pointer.
    /// Validates the range first via `wasm_runtime_validate_app_addr`,
    /// then converts via `wasm_runtime_addr_app_to_native`.
    ///
    /// A zero-length request is treated as valid and returns a
    /// well-defined (non-null) pointer at the offset. Callers that
    /// receive a zero-length slice from this helper MUST NOT
    /// dereference it — the pointer is only guaranteed to be valid for
    /// `length` bytes.
    #[cfg(feature = "wamr")]
    pub fn guest_ptr_to_host_ptr(
        instance_ptr: wamr_sys::wasm_module_inst_t,
        offset: u64,
        length: u64,
    ) -> Result<*mut u8, FfiError> {
        if instance_ptr.is_null() {
            return Err(FfiError::WamrCall {
                call: "wasm_runtime_validate_app_addr",
                detail: "null instance pointer".into(),
            });
        }
        // Overflow check up-front so a nonsense (offset + length) can't
        // wrap and pass the WAMR-side validation by accident.
        if offset.checked_add(length).is_none() {
            return Err(FfiError::OutOfBounds { offset, length });
        }
        // SAFETY: both C symbols take a valid module-instance pointer
        // (checked above for non-null) and u64 args by value; they
        // return bool / *void without any Rust-side aliasing concerns.
        let ok = unsafe { wasm_sys_validate_app_addr(instance_ptr, offset, length) };
        if !ok {
            return Err(FfiError::OutOfBounds { offset, length });
        }
        // SAFETY: `wasm_runtime_addr_app_to_native` reads WAMR-owned
        // memory and returns a pointer into the module's linear memory.
        // The returned pointer is valid for exactly `length` bytes per
        // the preceding validate call. May be null on failure.
        let ptr = unsafe { wamr_sys::wasm_runtime_addr_app_to_native(instance_ptr, offset) };
        if ptr.is_null() {
            return Err(FfiError::OutOfBounds { offset, length });
        }
        Ok(ptr.cast::<u8>())
    }

    /// Default-build stub for [`guest_ptr_to_host_ptr`].
    #[cfg(not(feature = "wamr"))]
    #[allow(unused_variables)]
    pub fn guest_ptr_to_host_ptr(
        _instance_ptr: *mut core::ffi::c_void,
        _offset: u64,
        _length: u64,
    ) -> Result<*mut u8, FfiError> {
        Err(FfiError::NotBuilt)
    }

    /// Translate a host pointer back into a guest (app) offset.
    /// Validates via `wasm_runtime_validate_native_addr` before
    /// calling `wasm_runtime_addr_native_to_app`.
    ///
    /// Returns `Err(OutOfBounds)` if the pointer does not belong to
    /// the module's memory space.
    #[cfg(feature = "wamr")]
    pub fn host_ptr_to_guest_ptr(
        instance_ptr: wamr_sys::wasm_module_inst_t,
        host_ptr: *mut u8,
        length: u64,
    ) -> Result<u64, FfiError> {
        if instance_ptr.is_null() || host_ptr.is_null() {
            return Err(FfiError::OutOfBounds { offset: 0, length });
        }
        // SAFETY: validation call takes raw pointers + size by value;
        // no aliasing invariants on either side.
        let ok = unsafe {
            wamr_sys::wasm_runtime_validate_native_addr(
                instance_ptr,
                host_ptr.cast::<core::ffi::c_void>(),
                length,
            )
        };
        if !ok {
            return Err(FfiError::OutOfBounds { offset: 0, length });
        }
        // SAFETY: WAMR converts the validated host pointer into its
        // app offset counterpart. Returns 0 on failure, which we treat
        // as out-of-bounds.
        let app =
            unsafe { wamr_sys::wasm_runtime_addr_native_to_app(instance_ptr, host_ptr.cast()) };
        Ok(app)
    }

    /// Default-build stub for [`host_ptr_to_guest_ptr`].
    #[cfg(not(feature = "wamr"))]
    #[allow(unused_variables)]
    pub fn host_ptr_to_guest_ptr(
        _instance_ptr: *mut core::ffi::c_void,
        _host_ptr: *mut u8,
        _length: u64,
    ) -> Result<u64, FfiError> {
        Err(FfiError::NotBuilt)
    }

    // ---- private thin extern "C" shim ---------------------------------
    //
    // `wasm_runtime_validate_app_addr` is declared in bindgen with an
    // `unsafe` call site; wrapping it in a tiny function keeps the
    // module bodies above readable.

    #[cfg(feature = "wamr")]
    #[inline]
    unsafe fn wasm_sys_validate_app_addr(
        instance_ptr: wamr_sys::wasm_module_inst_t,
        offset: u64,
        length: u64,
    ) -> bool {
        // SAFETY: the caller has confirmed `instance_ptr` is non-null;
        // the C function has no aliasing requirements.
        unsafe { wamr_sys::wasm_runtime_validate_app_addr(instance_ptr, offset, length) }
    }
}

// ---------------------------------------------------------------------------
// mod reflection — imports / exports / function-type enumeration
// ---------------------------------------------------------------------------

/// Enumerates the imports / exports of a module and reads back
/// function-parameter / result value-kinds.
///
/// Enumeration APIs (`_get_import_count / _type`) are in the v1.0.0
/// `wamr-sys` tag, but the detailed-type union that would let us fill
/// in `func-type`, `memory-type`, `table-type`, and `global-type` for
/// each import/export is NOT: `wasm_import_type` there is just
/// `(module_name, name, kind, linked)`. Callers wire this up as
/// "kind-only" reflection and fill in default type-detail — see the
/// crate `lib.rs` for how the WIT `ExternalType` variants are
/// synthesized.
pub mod reflection {
    use super::FfiError;

    /// Kind discriminator for imports / exports — mirrors WAMR's
    /// `wasm_import_export_kind_t` enum. Kept independent of `wamr-sys`
    /// types so callers can pattern-match under the default build.
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub enum ImportExportKind {
        /// Function import / export.
        Function,
        /// Table import / export.
        Table,
        /// Memory import / export.
        Memory,
        /// Global import / export.
        Global,
    }

    /// One module import: `(module_name, name, kind)`.
    #[derive(Clone, Debug)]
    pub struct ImportInfo {
        /// The import-source module name (e.g. `"env"` or `"wasmcm:runtime"`).
        pub module_name: String,
        /// The import-symbol name.
        pub name: String,
        /// The import kind — see [`ImportExportKind`].
        pub kind: ImportExportKind,
    }

    /// One module export: `(name, kind)`.
    #[derive(Clone, Debug)]
    pub struct ExportInfo {
        /// The export-symbol name.
        pub name: String,
        /// The export kind — see [`ImportExportKind`].
        pub kind: ImportExportKind,
    }

    /// Value-kind (per the WAMR enum) — mirrors `wasm_valkind_t`.
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub enum ValKind {
        /// `i32` core value.
        I32,
        /// `i64` core value.
        I64,
        /// `f32` core value.
        F32,
        /// `f64` core value.
        F64,
        /// `v128` SIMD value.
        V128,
        /// `funcref` — WAMR uses `WASM_FUNCREF = 129`.
        Funcref,
        /// `externref` / `anyref` — WAMR uses `WASM_EXTERNREF = 128`.
        Externref,
    }

    /// Enumerate a module's imports. Returns `Ok(vec)` on success;
    /// `Err` if the C `wasm_runtime_get_import_count` returns -1.
    #[cfg(feature = "wamr")]
    pub fn module_imports(
        module_ptr: wamr_sys::wasm_module_t,
    ) -> Result<Vec<ImportInfo>, FfiError> {
        if module_ptr.is_null() {
            return Err(FfiError::WamrCall {
                call: "wasm_runtime_get_import_count",
                detail: "null module pointer".into(),
            });
        }
        // SAFETY: WAMR's count fn takes a valid module pointer by value.
        let count = unsafe { wamr_sys::wasm_runtime_get_import_count(module_ptr) };
        if count < 0 {
            return Err(FfiError::WamrCall {
                call: "wasm_runtime_get_import_count",
                detail: format!("returned {count}"),
            });
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let mut it: wamr_sys::wasm_import_t = unsafe { core::mem::zeroed() };
            // SAFETY: WAMR fills the `wasm_import_type` struct by
            // pointer. The struct is stack-allocated + zeroed, valid for
            // the duration of the call. WAMR does NOT take ownership of
            // the returned C-strings — they point into the module's own
            // memory and live as long as the module does.
            unsafe {
                wamr_sys::wasm_runtime_get_import_type(module_ptr, i, &raw mut it);
            }
            let module_name = c_str_to_string(it.module_name);
            let name = c_str_to_string(it.name);
            let kind = decode_kind(it.kind);
            out.push(ImportInfo {
                module_name,
                name,
                kind,
            });
        }
        Ok(out)
    }

    /// Default-build stub for [`module_imports`].
    #[cfg(not(feature = "wamr"))]
    #[allow(unused_variables)]
    pub fn module_imports(
        _module_ptr: *mut core::ffi::c_void,
    ) -> Result<Vec<ImportInfo>, FfiError> {
        Err(FfiError::NotBuilt)
    }

    /// Enumerate a module's exports. Returns `Ok(vec)` on success;
    /// `Err` if the C `wasm_runtime_get_export_count` returns -1.
    #[cfg(feature = "wamr")]
    pub fn module_exports(
        module_ptr: wamr_sys::wasm_module_t,
    ) -> Result<Vec<ExportInfo>, FfiError> {
        if module_ptr.is_null() {
            return Err(FfiError::WamrCall {
                call: "wasm_runtime_get_export_count",
                detail: "null module pointer".into(),
            });
        }
        // SAFETY: WAMR's count fn takes a valid module pointer by value.
        let count = unsafe { wamr_sys::wasm_runtime_get_export_count(module_ptr) };
        if count < 0 {
            return Err(FfiError::WamrCall {
                call: "wasm_runtime_get_export_count",
                detail: format!("returned {count}"),
            });
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let mut et: wamr_sys::wasm_export_t = unsafe { core::mem::zeroed() };
            // SAFETY: same reasoning as `module_imports`.
            unsafe {
                wamr_sys::wasm_runtime_get_export_type(module_ptr, i, &raw mut et);
            }
            let name = c_str_to_string(et.name);
            let kind = decode_kind(et.kind);
            out.push(ExportInfo { name, kind });
        }
        Ok(out)
    }

    /// Default-build stub for [`module_exports`].
    #[cfg(not(feature = "wamr"))]
    #[allow(unused_variables)]
    pub fn module_exports(
        _module_ptr: *mut core::ffi::c_void,
    ) -> Result<Vec<ExportInfo>, FfiError> {
        Err(FfiError::NotBuilt)
    }

    /// Read the `(param_types, result_types)` value-kinds for a
    /// function instance. Requires BOTH the function pointer AND the
    /// owning module-instance pointer per the WAMR C signature.
    ///
    /// The `wamr-rust-sdk::function::Function` struct does not expose
    /// its underlying `wasm_function_inst_t`; callers that need to
    /// invoke this on an SDK-owned Function must add an upstream
    /// accessor first (see ADR-013 Enforcement point 3).
    #[cfg(feature = "wamr")]
    pub fn function_type(
        func_ptr: wamr_sys::wasm_function_inst_t,
        instance_ptr: wamr_sys::wasm_module_inst_t,
    ) -> Result<(Vec<ValKind>, Vec<ValKind>), FfiError> {
        if func_ptr.is_null() || instance_ptr.is_null() {
            return Err(FfiError::WamrCall {
                call: "wasm_func_get_param_count",
                detail: "null function or instance pointer".into(),
            });
        }
        // SAFETY: both C calls take valid pointers by value + no
        // aliasing invariants.
        let param_count = unsafe { wamr_sys::wasm_func_get_param_count(func_ptr, instance_ptr) };
        let result_count = unsafe { wamr_sys::wasm_func_get_result_count(func_ptr, instance_ptr) };
        let mut params_raw = vec![0u8; param_count as usize];
        let mut results_raw = vec![0u8; result_count as usize];
        if param_count > 0 {
            // SAFETY: caller owns the buffer; WAMR writes `param_count`
            // bytes and does not retain the pointer.
            unsafe {
                wamr_sys::wasm_func_get_param_types(
                    func_ptr,
                    instance_ptr,
                    params_raw.as_mut_ptr(),
                );
            }
        }
        if result_count > 0 {
            // SAFETY: same reasoning as above.
            unsafe {
                wamr_sys::wasm_func_get_result_types(
                    func_ptr,
                    instance_ptr,
                    results_raw.as_mut_ptr(),
                );
            }
        }
        let params = params_raw.iter().map(|k| decode_valkind(*k)).collect();
        let results = results_raw.iter().map(|k| decode_valkind(*k)).collect();
        Ok((params, results))
    }

    /// Default-build stub for [`function_type`].
    #[cfg(not(feature = "wamr"))]
    #[allow(unused_variables)]
    pub fn function_type(
        _func_ptr: *mut core::ffi::c_void,
        _instance_ptr: *mut core::ffi::c_void,
    ) -> Result<(Vec<ValKind>, Vec<ValKind>), FfiError> {
        Err(FfiError::NotBuilt)
    }

    // ---- private helpers ---------------------------------------------

    #[cfg(feature = "wamr")]
    fn c_str_to_string(ptr: *const core::ffi::c_char) -> String {
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: WAMR's import/export type structs carry pointers into
        // module-owned strings; they are NUL-terminated per the C API
        // contract and remain valid for the lifetime of the module.
        unsafe { core::ffi::CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }

    #[cfg(feature = "wamr")]
    fn decode_kind(k: wamr_sys::wasm_import_export_kind_t) -> ImportExportKind {
        match k {
            wamr_sys::wasm_import_export_kind_t_WASM_IMPORT_EXPORT_KIND_TABLE => {
                ImportExportKind::Table
            }
            wamr_sys::wasm_import_export_kind_t_WASM_IMPORT_EXPORT_KIND_MEMORY => {
                ImportExportKind::Memory
            }
            wamr_sys::wasm_import_export_kind_t_WASM_IMPORT_EXPORT_KIND_GLOBAL => {
                ImportExportKind::Global
            }
            // `WASM_IMPORT_EXPORT_KIND_FUNC` is the default (0).
            _ => ImportExportKind::Function,
        }
    }

    #[cfg(feature = "wamr")]
    fn decode_valkind(k: u8) -> ValKind {
        // WAMR's `wasm_valkind_enum`: I32=0, I64=1, F32=2, F64=3, V128=4,
        // ANYREF/EXTERNREF=128, FUNCREF=129.
        // WAMR C `wasm_valkind_enum`: I32=0, I64=1, F32=2, F64=3,
        // V128=4, ANYREF=128, FUNCREF=129.  v1.1.0 wamr-sys exposes
        // all of these; use the named constants.
        match u32::from(k) {
            wamr_sys::wasm_valkind_enum_WASM_I64 => ValKind::I64,
            wamr_sys::wasm_valkind_enum_WASM_F32 => ValKind::F32,
            wamr_sys::wasm_valkind_enum_WASM_F64 => ValKind::F64,
            wamr_sys::wasm_valkind_enum_WASM_V128 => ValKind::V128,
            wamr_sys::wasm_valkind_enum_WASM_FUNCREF => ValKind::Funcref,
            // ANYREF and EXTERNREF both map to Externref.
            k if k == 128 => ValKind::Externref,
            // Default is i32 for the numeric-value case.
            _ => ValKind::I32,
        }
    }
}

// ---------------------------------------------------------------------------
// mod table — table ops
// ---------------------------------------------------------------------------

/// Table-family FFI. The pinned v1.0.0 `wamr-sys` tag has NO
/// `wasm_table_inst_t` type or `wasm_runtime_get_export_table_inst`
/// accessor, so every helper below returns
/// [`FfiError::WamrCall`] naming the specific missing symbol.
///
/// The public signatures are stable — a follow-up landing that bumps
/// `wamr-sys` to a version with the table surface can wire real
/// bodies here without changing callers.
pub mod table {
    use super::FfiError;

    /// Look up a table export by name — returns the raw
    /// `wasm_table_inst_t` if the export exists.
    ///
    /// See [`super::upstream_status::INSTANCE_EXPORT_TABLE`] for the
    /// specific gap.
    #[cfg(feature = "wamr")]
    #[allow(unused_variables)]
    pub fn find_export(
        instance_ptr: wamr_sys::wasm_module_inst_t,
        name: &str,
    ) -> Result<Option<*mut core::ffi::c_void>, FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_runtime_get_export_table_inst",
            detail: super::upstream_status::INSTANCE_EXPORT_TABLE.into(),
        })
    }

    /// Default-build stub for [`find_export`].
    #[cfg(not(feature = "wamr"))]
    #[allow(unused_variables)]
    pub fn find_export(
        _instance_ptr: *mut core::ffi::c_void,
        _name: &str,
    ) -> Result<Option<*mut core::ffi::c_void>, FfiError> {
        Err(FfiError::NotBuilt)
    }

    /// Read a table entry — returns the raw slot bytes.
    ///
    /// See [`super::upstream_status::TABLE_GET`] for the specific gap.
    #[allow(unused_variables)]
    pub fn get(table_ptr: *mut core::ffi::c_void, index: u32) -> Result<u64, FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_table_get_func_inst",
            detail: super::upstream_status::TABLE_GET.into(),
        })
    }

    /// Set a table entry from raw slot bytes.
    ///
    /// See [`super::upstream_status::TABLE_SET`] — this is a WAMR
    /// embedder-API limitation, not merely a v1.0.0 gap.
    #[allow(unused_variables)]
    pub fn set(table_ptr: *mut core::ffi::c_void, index: u32, value: u64) -> Result<(), FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_table_set",
            detail: super::upstream_status::TABLE_SET.into(),
        })
    }

    /// Grow a table by `delta` slots initialized to `init`.
    ///
    /// See [`super::upstream_status::TABLE_GROW`] — this is a WAMR
    /// embedder-API limitation, not merely a v1.0.0 gap.
    #[allow(unused_variables)]
    pub fn grow(table_ptr: *mut core::ffi::c_void, delta: u32, init: u64) -> Result<u32, FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_table_grow",
            detail: super::upstream_status::TABLE_GROW.into(),
        })
    }

    /// Current table size, in slots.
    #[allow(unused_variables)]
    pub fn size(table_ptr: *mut core::ffi::c_void) -> Result<u32, FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_table_inst_t.cur_size (no v1.0.0 surface)",
            detail: "wasm_table_inst_t struct not exposed by wamr-sys v1.0.0".into(),
        })
    }

    /// Read the table type — element kind + min/max.
    #[allow(unused_variables)]
    pub fn type_of(
        table_ptr: *mut core::ffi::c_void,
    ) -> Result<(super::reflection::ValKind, u32, Option<u32>), FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_table_type_get_elem_kind (no v1.0.0 surface)",
            detail: "wasm_table_type_t API not exposed by wamr-sys v1.0.0".into(),
        })
    }

    /// Copy a run of `n` entries between two tables.
    #[allow(unused_variables)]
    pub fn copy(
        dst_table: *mut core::ffi::c_void,
        dst_start: u32,
        src_table: *mut core::ffi::c_void,
        src_start: u32,
        n: u32,
    ) -> Result<(), FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_table_copy (no v1.0.0 surface)",
            detail: "no host-visible table.copy in wamr-sys v1.0.0".into(),
        })
    }

    /// Fill a run of `n` entries in `table` with `value` starting at
    /// `start`.
    #[allow(unused_variables)]
    pub fn fill(
        table_ptr: *mut core::ffi::c_void,
        start: u32,
        value: u64,
        n: u32,
    ) -> Result<(), FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_table_fill (no v1.0.0 surface)",
            detail: "no host-visible table.fill in wamr-sys v1.0.0".into(),
        })
    }
}

// ---------------------------------------------------------------------------
// mod global — global ops
// ---------------------------------------------------------------------------

/// Global-family FFI. Same status as [`table`]: the v1.0.0
/// `wamr-sys` tag has no `wasm_global_inst_t` / `_get_export_global_inst`
/// surface, so all helpers report the specific missing symbol via
/// [`FfiError::WamrCall`].
pub mod global {
    use super::FfiError;

    /// Look up a global export by name.
    ///
    /// See [`super::upstream_status::INSTANCE_EXPORT_GLOBAL`] for the
    /// specific gap.
    #[cfg(feature = "wamr")]
    #[allow(unused_variables)]
    pub fn find_export(
        instance_ptr: wamr_sys::wasm_module_inst_t,
        name: &str,
    ) -> Result<Option<*mut core::ffi::c_void>, FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_runtime_get_export_global_inst",
            detail: super::upstream_status::INSTANCE_EXPORT_GLOBAL.into(),
        })
    }

    /// Default-build stub for [`find_export`].
    #[cfg(not(feature = "wamr"))]
    #[allow(unused_variables)]
    pub fn find_export(
        _instance_ptr: *mut core::ffi::c_void,
        _name: &str,
    ) -> Result<Option<*mut core::ffi::c_void>, FfiError> {
        Err(FfiError::NotBuilt)
    }

    /// Read the current value of a global.
    #[allow(unused_variables)]
    pub fn get(global_ptr: *mut core::ffi::c_void) -> Result<u64, FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_global_inst_t.global_data (no v1.0.0 surface)",
            detail: "wasm_global_inst_t struct not exposed by wamr-sys v1.0.0".into(),
        })
    }

    /// Store a new value into a mutable global.
    ///
    /// See [`super::upstream_status::GLOBAL_SET`]. WAMR ships no
    /// dedicated `wasm_global_set` — after `wasm_runtime_get_export_global_inst`
    /// bumps in via a wamr-sys version bump, the intended embedder path
    /// is a direct write to `wasm_global_inst_t.global_data`.
    #[allow(unused_variables)]
    pub fn set(global_ptr: *mut core::ffi::c_void, value: u64) -> Result<(), FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_global_inst_t.global_data (direct write)",
            detail: super::upstream_status::GLOBAL_SET.into(),
        })
    }

    /// Read the global's declared type.
    #[allow(unused_variables)]
    pub fn type_of(
        global_ptr: *mut core::ffi::c_void,
    ) -> Result<(super::reflection::ValKind, bool), FfiError> {
        Err(FfiError::WamrCall {
            call: "wasm_global_type_get_valkind (no v1.0.0 surface)",
            detail: "wasm_global_type_t API not exposed by wamr-sys v1.0.0".into(),
        })
    }
}

// ---------------------------------------------------------------------------
// mod native — native-symbol registration for the dispatcher pool
// ---------------------------------------------------------------------------

/// Native-symbol registration — used ONCE at engine init to install
/// the 256-slot dispatcher pool from
/// [`crate::dispatcher::DispatcherPool`].
///
/// WAMR's `wasm_runtime_register_natives` binds
/// `(module_name, symbol_name, function_ptr, signature)` tuples
/// globally on the runtime. There is no per-instantiate register/
/// unregister path pre-WAMR 2.0, so the crate reserves
/// [`crate::POOL_SIZE`] uniquely-named entries up front and routes
/// each `wasmcm_dispatcher_N` symbol to a trampoline that indexes
/// into a runtime-owned handler table.
///
/// The `NativeSymbol` array MUST outlive the runtime — WAMR does
/// not copy the strings or the array. Callers commonly leak it into
/// a `Box::leak(...)` or hold it in a `static`.
pub mod native {
    use super::FfiError;

    /// Register a batch of `NativeSymbol` entries against WAMR's
    /// global native-symbol table. The `module_name` is the WAMR-side
    /// import module name every guest binding will use — for the
    /// dispatcher pool, the convention is `"wasmcm_dispatch"`.
    ///
    /// # Safety
    ///
    /// This wrapper is safe to call, but the underlying WAMR
    /// contract requires:
    ///
    /// - `symbols` must remain alive AND unmoved for the lifetime of
    ///   the runtime — caller usually uses `Box::leak`.
    /// - Function pointers inside each `NativeSymbol` must be
    ///   `extern "C"` and match the signature string in the same
    ///   `NativeSymbol`.
    /// - The signature-string letters follow WAMR's convention:
    ///   `i` = i32, `I` = i64, `f` = f32, `F` = f64, `r` = externref,
    ///   `*` = pointer, `~` = length-of-preceding-pointer,
    ///   `$` = C-string. Return type is at the tail after `()`.
    ///
    /// See `wasm_export.h::wasm_runtime_register_natives` for the
    /// authoritative contract.
    #[cfg(feature = "wamr")]
    pub fn register_native_symbol_pool(
        module_name: &core::ffi::CStr,
        symbols: &'static mut [wamr_sys::NativeSymbol],
    ) -> Result<(), FfiError> {
        let n = symbols.len() as u32;
        // SAFETY: WAMR reads the array in-place; the caller has bound
        // `symbols` to a `'static` reference so aliasing invariants
        // hold. `module_name.as_ptr()` is NUL-terminated by CStr.
        let ok = unsafe {
            wamr_sys::wasm_runtime_register_natives(module_name.as_ptr(), symbols.as_mut_ptr(), n)
        };
        if ok {
            Ok(())
        } else {
            Err(FfiError::WamrCall {
                call: "wasm_runtime_register_natives",
                detail: format!("returned false; {n} symbols were being registered"),
            })
        }
    }

    /// Default-build stub for [`register_native_symbol_pool`].
    #[cfg(not(feature = "wamr"))]
    #[allow(unused_variables)]
    pub fn register_native_symbol_pool(
        _module_name: &core::ffi::CStr,
        _symbols: &'static mut [()],
    ) -> Result<(), FfiError> {
        Err(FfiError::NotBuilt)
    }

    /// Undo a previous [`register_native_symbol_pool`] call.
    /// `symbols` must be the same array (same pointer) that was
    /// registered — WAMR compares by pointer.
    #[cfg(feature = "wamr")]
    pub fn unregister_native_symbol_pool(
        module_name: &core::ffi::CStr,
        symbols: &'static mut [wamr_sys::NativeSymbol],
    ) -> Result<(), FfiError> {
        // SAFETY: same aliasing story as `register_native_symbol_pool`.
        let ok = unsafe {
            wamr_sys::wasm_runtime_unregister_natives(module_name.as_ptr(), symbols.as_mut_ptr())
        };
        if ok {
            Ok(())
        } else {
            Err(FfiError::WamrCall {
                call: "wasm_runtime_unregister_natives",
                detail: "returned false".into(),
            })
        }
    }

    /// Default-build stub for [`unregister_native_symbol_pool`].
    #[cfg(not(feature = "wamr"))]
    #[allow(unused_variables)]
    pub fn unregister_native_symbol_pool(
        _module_name: &core::ffi::CStr,
        _symbols: &'static mut [()],
    ) -> Result<(), FfiError> {
        Err(FfiError::NotBuilt)
    }
}

// ---------------------------------------------------------------------------
// Tests.
//
// Under the default build the wrappers all return `FfiError::NotBuilt`;
// those paths are exercised in the tests below. The `--features wamr`
// tests are gated on `cfg(all(test, feature = "wamr"))` and require the
// WAMR C sources to build via cmake — see ADR-013 crate `README.md`.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests_default_build {
    use super::*;

    #[test]
    fn addr_translation_returns_not_built_under_default() {
        // Under `--features wamr` the raw pointer types are the
        // typed WAMR structs (`WASMModuleInstanceCommon`, etc.);
        // under default they're `c_void` (the opaque-fallback used by
        // the not-built path). Cast the null pointer to the type the
        // helper actually expects.
        #[cfg(feature = "wamr")]
        let dummy = core::ptr::null_mut::<wamr_sys::WASMModuleInstanceCommon>();
        #[cfg(not(feature = "wamr"))]
        let dummy: *mut core::ffi::c_void = core::ptr::null_mut();
        let r = addr::guest_ptr_to_host_ptr(dummy, 0, 0);
        #[cfg(not(feature = "wamr"))]
        assert!(matches!(r, Err(FfiError::NotBuilt)));
        // Under `--features wamr`, a null instance_ptr surfaces as a
        // WamrCall error — see the feature-gated tests below.
        #[cfg(feature = "wamr")]
        assert!(matches!(r, Err(FfiError::WamrCall { .. })));
    }

    #[test]
    fn reflection_returns_not_built_under_default() {
        #[cfg(feature = "wamr")]
        let dummy = core::ptr::null_mut::<wamr_sys::WASMModuleCommon>();
        #[cfg(not(feature = "wamr"))]
        let dummy: *mut core::ffi::c_void = core::ptr::null_mut();
        let r = reflection::module_imports(dummy);
        #[cfg(not(feature = "wamr"))]
        assert!(matches!(r, Err(FfiError::NotBuilt)));
        #[cfg(feature = "wamr")]
        assert!(matches!(r, Err(FfiError::WamrCall { .. })));
    }

    #[test]
    fn table_family_names_the_missing_symbol() {
        let ptr: *mut core::ffi::c_void = core::ptr::null_mut();
        // The `get / set / grow / size / type_of / copy / fill` helpers
        // are unconditional (they don't call into wamr-sys); each names
        // the specific missing symbol so the error is greppable.
        let e = table::get(ptr, 0).unwrap_err();
        match e {
            FfiError::WamrCall { call, .. } => {
                assert_eq!(call, "wasm_table_get_func_inst");
            }
            other => panic!("expected WamrCall, got {other:?}"),
        }
        // Post-Blocker-1 refactor: table::set / table::grow name the WAMR
        // *embedder-API* limitation (no per-op v1.0.0 caveat), so their
        // `call` fields are the raw C symbol names.
        match table::set(ptr, 0, 0).unwrap_err() {
            FfiError::WamrCall { call, .. } => assert_eq!(call, "wasm_table_set"),
            other => panic!("expected WamrCall, got {other:?}"),
        }
        match table::grow(ptr, 1, 0).unwrap_err() {
            FfiError::WamrCall { call, .. } => assert_eq!(call, "wasm_table_grow"),
            other => panic!("expected WamrCall, got {other:?}"),
        }
        assert!(table::size(ptr).is_err());
        assert!(table::type_of(ptr).is_err());
        assert!(table::copy(ptr, 0, ptr, 0, 0).is_err());
        assert!(table::fill(ptr, 0, 0, 0).is_err());
    }

    #[test]
    fn global_family_names_the_missing_symbol() {
        let ptr: *mut core::ffi::c_void = core::ptr::null_mut();
        assert!(global::get(ptr).is_err());
        // global::set now points at the direct-struct-write path.
        match global::set(ptr, 0).unwrap_err() {
            FfiError::WamrCall { call, .. } => {
                assert_eq!(call, "wasm_global_inst_t.global_data (direct write)");
            }
            other => panic!("expected WamrCall, got {other:?}"),
        }
        assert!(global::type_of(ptr).is_err());
    }

    #[test]
    fn upstream_status_entries_are_populated_and_tagged() {
        // Every entry MUST start with one of the legend tags so
        // callers can grep-classify without parsing free text.
        // Legend after WAMR gap-closing iterations: WIRED / WIRED
        // (funcref) / STILL SDK-GAP / WAMR-GAP.
        let all: &[(&str, &str)] = &[
            (
                "INSTANCE_EXPORT_TABLE",
                upstream_status::INSTANCE_EXPORT_TABLE,
            ),
            (
                "INSTANCE_EXPORT_GLOBAL",
                upstream_status::INSTANCE_EXPORT_GLOBAL,
            ),
            ("MEMORY_GROW", upstream_status::MEMORY_GROW),
            ("MEMORY_SIZE_PAGES", upstream_status::MEMORY_SIZE_PAGES),
            ("TABLE_GROW", upstream_status::TABLE_GROW),
            ("TABLE_GET", upstream_status::TABLE_GET),
            ("TABLE_SET", upstream_status::TABLE_SET),
            ("GLOBAL_SET", upstream_status::GLOBAL_SET),
            ("FUNC_TYPE_OF", upstream_status::FUNC_TYPE_OF),
            (
                "NATIVE_SYMBOL_LIFECYCLE",
                upstream_status::NATIVE_SYMBOL_LIFECYCLE,
            ),
            ("V128_NATIVE_SYMBOL", upstream_status::V128_NATIVE_SYMBOL),
            ("MULTI_MEMORY", upstream_status::MULTI_MEMORY),
        ];
        for (name, msg) in all {
            assert!(
                msg.starts_with("WIRED")
                    || msg.starts_with("STILL SDK-GAP")
                    || msg.starts_with("WAMR-GAP")
                    || msg.starts_with("WAMR-DESIGN"),
                "{name} is not tagged with a legend prefix: {msg}"
            );
            assert!(!msg.is_empty(), "{name} is empty");
        }
    }

    #[test]
    fn upstream_status_classification_matches_expected_kind() {
        // Legend after the upstream-triage pass:
        //   * WIRED — implementation lives + tests pass.
        //   * WAMR-DESIGN — WAMR maintainers have explicitly declined
        //     the surface; workaround is a guest-side proxy export.
        //     Filing an upstream PR would be rejected — see
        //     docs/wamr-table-mutation-upstream-gap.md for citations.
        //   * WAMR-GAP — real capability gap where an upstream
        //     contribution is at least plausible (e.g. V128 native
        //     signature letter — TODO in source, no explicit refusal).
        assert!(upstream_status::INSTANCE_EXPORT_TABLE.starts_with("WIRED"));
        assert!(upstream_status::INSTANCE_EXPORT_GLOBAL.starts_with("WIRED"));
        assert!(upstream_status::MEMORY_GROW.starts_with("WIRED"));
        assert!(upstream_status::MEMORY_SIZE_PAGES.starts_with("WIRED"));
        assert!(upstream_status::TABLE_GROW.starts_with("WAMR-DESIGN"));
        assert!(upstream_status::TABLE_GET.starts_with("WIRED"));
        assert!(upstream_status::TABLE_SET.starts_with("WAMR-DESIGN"));
        assert!(upstream_status::GLOBAL_SET.starts_with("WIRED"));
        assert!(upstream_status::FUNC_TYPE_OF.starts_with("WIRED"));
        assert!(upstream_status::NATIVE_SYMBOL_LIFECYCLE.starts_with("WIRED"));
        assert!(upstream_status::V128_NATIVE_SYMBOL.starts_with("WAMR-GAP"));
        assert!(upstream_status::MULTI_MEMORY.starts_with("WAMR-GAP"));
    }
}

#[cfg(all(test, feature = "wamr"))]
mod tests_wamr_feature {
    //! Feature-gated tests that reach into real WAMR C symbols.
    //!
    //! These require `--features wamr` AND the WAMR C sources built via
    //! cmake — mirrors the `#[ignore]` smoke tests in `tests/smoke.rs`.
    //! They are not run in default CI; the WAMR cmake requirement is
    //! carried by the crate feature flag alone.

    use super::*;

    #[test]
    fn addr_translation_rejects_null_instance() {
        let null_inst: wamr_sys::wasm_module_inst_t = core::ptr::null_mut();
        let r = addr::guest_ptr_to_host_ptr(null_inst, 0, 0);
        assert!(matches!(r, Err(FfiError::WamrCall { .. })));
    }

    #[test]
    fn addr_translation_rejects_overflow() {
        // Force offset + length to overflow u64.
        let dummy_but_nonnull: wamr_sys::wasm_module_inst_t = 0x1 as _;
        let r = addr::guest_ptr_to_host_ptr(dummy_but_nonnull, u64::MAX, 1);
        assert!(matches!(r, Err(FfiError::OutOfBounds { .. })));
    }

    #[test]
    fn reflection_module_imports_rejects_null() {
        let null: wamr_sys::wasm_module_t = core::ptr::null_mut();
        let r = reflection::module_imports(null);
        assert!(matches!(r, Err(FfiError::WamrCall { .. })));
    }

    #[test]
    fn reflection_module_exports_rejects_null() {
        let null: wamr_sys::wasm_module_t = core::ptr::null_mut();
        let r = reflection::module_exports(null);
        assert!(matches!(r, Err(FfiError::WamrCall { .. })));
    }

    #[test]
    fn reflection_function_type_rejects_null() {
        let null_f: wamr_sys::wasm_function_inst_t = core::ptr::null_mut();
        let null_i: wamr_sys::wasm_module_inst_t = core::ptr::null_mut();
        let r = reflection::function_type(null_f, null_i);
        assert!(matches!(r, Err(FfiError::WamrCall { .. })));
    }

    #[test]
    fn table_find_export_reports_missing_v1_symbol() {
        let null_i: wamr_sys::wasm_module_inst_t = core::ptr::null_mut();
        let r = table::find_export(null_i, "any");
        match r {
            Err(FfiError::WamrCall { call, .. }) => {
                assert_eq!(call, "wasm_runtime_get_export_table_inst");
            }
            other => {
                panic!("expected WamrCall naming wasm_runtime_get_export_table_inst, got {other:?}")
            }
        }
    }

    #[test]
    fn global_find_export_reports_missing_v1_symbol() {
        let null_i: wamr_sys::wasm_module_inst_t = core::ptr::null_mut();
        let r = global::find_export(null_i, "any");
        match r {
            Err(FfiError::WamrCall { call, .. }) => {
                assert_eq!(call, "wasm_runtime_get_export_global_inst");
            }
            other => panic!(
                "expected WamrCall naming wasm_runtime_get_export_global_inst, got {other:?}"
            ),
        }
    }
}
