// wasmos:host/transport@0.1.0 — JS implementation.
//
// Fills the `"wasmos:host/transport@0.1.0"` (47 primitives) and
// `"wasmos:host/embedder-callbacks@0.1.0"` (1 primitive) import bags
// the runtime-guest wasm binds via `wit_bindgen::generate!` after
// ADR-010 Phase 2A retired the raw `env.host_*` C-ABI extern block.
// Each handler decodes the Canonical-ABI wire shape wit-bindgen 0.36
// emits (list<u8> -> (ptr, len); string -> (ptr, len); u64 handles
// verbatim) and writes the `result<T, error>` return into the
// caller-supplied ret area passed as the trailing i32 parameter.
//
// # Cross-lane parity
//
// Sibling impls: hosts/rust/src/primitives.rs (`install_wit_transport`)
// and adapters/endive/…/WasmcmRuntimeGuestLoader.java
// (`buildTransportImportHandlers`). Handler bodies mirror those
// arm-for-arm — semantics and error wording track the wasmtime lane;
// wire layouts match wit-bindgen 0.36 for wasm32.
//
// # Divergences from the Rust host lane
//
// - Sync compile: baseline JS has `new WebAssembly.Module(bytes)`
//   available on Node/Deno/Bun and off-main-thread on browsers. The
//   WIT signature is synchronous so this is the only path — same
//   trade-off as `hosts/js-cm/src/core_engine.mjs::compile`.
//
// - Function-import instantiate: `host-instantiate-with-imports`
//   decodes the runtime-side imports frame the same way the Rust lane
//   does. Function bindings would need dispatcher-frame wiring
//   analogous to `core_engine.mjs`; today the JS transport lane
//   returns `unsupported-feature` on non-empty imports (parity with
//   the Rust lane's current M11-era stub).
//
// - Table refs / funcref construction: identical `unsupported-feature`
//   surface to `core_engine.mjs` — the JS boundary can't materialise
//   funcref/externref values.
//
// # Ret-area layouts (wit-bindgen 0.36 for wasm32)
//
//   result<u64, error>       : 24B  (disc@0, pad, body@8)
//   result<u32, error>       : 20B  (disc@0, body@4)
//   result<f32, error>       : 20B  (disc@0, body@4)
//   result<f64, error>       : 24B  (disc@0, pad, body@8)
//   result<_,   error>       : 20B  (disc@0, err-body@4)
//   result<list<u8>, error>  : 20B  (disc@0, list-ptr@4, list-len@8)
//   result<list<u8>, string> : 12B  (disc@0, body@4)
//   list<u8>  (alone)        :  8B  (ptr@0, len@4)
//
// `error = { tag: u32, message: string, trap-subtag: u32 }` is a
// 16-byte struct: tag@0, msg_ptr@4, msg_len@8, trap_subtag@12.
// Strings/lists that live in the ret area are allocated inside the
// guest via `cabi_realloc(0, 0, align, size)`.

import { makeHandleTable, errors } from "@tegmentum/wasmcm-host-shim";
import { normalizeMemoryContext } from "./host_providers.mjs";

const {
    HOST_ERR_INVALID,
    HOST_ERR_UNINSTANTIABLE,
    HOST_ERR_COMPILE,
    HOST_ERR_TRAP,
    HOST_ERR_UNSUPPORTED,
    HOST_ERR_INVALID_HANDLE,
    HOST_ERR_IO,
    HOST_TRAP_MEMORY_OUT_OF_BOUNDS,
    HOST_TRAP_OTHER,
    HOST_VT_I32,
    HOST_VT_I64,
    HOST_VT_F32,
    HOST_VT_F64,
    HOST_VT_V128,
    HOST_VT_FUNCREF,
    HOST_VT_EXTERNREF,
} = errors;

const utf8 = new TextDecoder("utf-8", { fatal: false });

const WIT_MODULE_TRANSPORT = "wasmos:host/transport@0.1.0";
const WIT_MODULE_EMBEDDER_CALLBACKS = "wasmos:host/embedder-callbacks@0.1.0";

/**
 * Build the wasmos:host/transport + embedder-callbacks impl bags.
 *
 * Returns:
 *   {
 *     bags: { "wasmos:host/transport@0.1.0": {...},
 *             "wasmos:host/embedder-callbacks@0.1.0": {...} },
 *     attach(instance): wire the guest's memory + cabi_realloc,
 *     registerHostCallback(providerHandle, dispatcher): wire callbacks,
 *     attachMemory(providerHandle, memoryContext): Holdout-3.5 memory-mode
 *       setter — returns `true` on success, `false` if the handle is
 *       not registered (parity with runtime-guest's
 *       `attach_memory_on_unknown_handle_returns_false` semantics),
 *     getProviderMemory(providerHandle): read the currently-attached
 *       memory context (or `null`) — surface for tests,
 *     _internal: { tables, ... }
 *   }
 *
 * Wire the returned `bags` into WebAssembly.instantiate's importObject
 * and call `attach(instance)` post-instantiate so the handlers can
 * reach guest memory to marshal Canonical-ABI list<u8> returns.
 */
export function createTransport(options = {}) {
    const providerRegistry = options.providerRegistry ?? null;

    const modules = makeHandleTable();
    const instances = makeHandleTable();
    const funcs = makeHandleTable();
    const memories = makeHandleTable();
    const tablesTbl = makeHandleTable();
    const globals = makeHandleTable();

    // Populated by attach(instance).
    const guest = { memory: null, cabiRealloc: null };

    // Wall-3 callback dispatchers — keyed by provider-handle. Each
    // slot is `{dispatcher, memory}`: the runtime looks up
    // `dispatcher` from `embedder-callbacks::host-call` and the
    // Holdout-3.5 canon-lower trampoline reads `memory` (an
    // optional `{memory, realloc, stringEncoding}` context populated
    // by `attachMemory(handle, ctx)`). Same shape as the JVM lane's
    // `hostCallbacks` map post-`attach-memory` landing.
    const hostCallbacks = new Map();

    // ----- guest-memory helpers -------------------------------------------

    function view() {
        if (!guest.memory) throw new Error("wasmos:host/transport: memory not attached yet");
        return new DataView(guest.memory.buffer);
    }
    function bytesU8() {
        if (!guest.memory) throw new Error("wasmos:host/transport: memory not attached yet");
        return new Uint8Array(guest.memory.buffer);
    }
    function readBytes(ptr, len) {
        return bytesU8().slice(ptr, ptr + len);
    }
    function readString(ptr, len) {
        return utf8.decode(bytesU8().subarray(ptr, ptr + len));
    }
    function writeBytesInto(ptr, src) {
        bytesU8().set(src, ptr);
    }
    /**
     * Allocate `size` bytes at `align` inside the guest via the
     * wit-bindgen-emitted `cabi_realloc(0, 0, align, size)` export.
     * Returns 0 on failure or when the guest doesn't publish
     * `cabi_realloc`; the caller then surfaces a diagnostic err.
     */
    function guestAlloc(size, align) {
        if (size === 0) return 0;
        if (!guest.cabiRealloc) return 0;
        return guest.cabiRealloc(0, 0, align, size) >>> 0;
    }

    // ----- Canonical-ABI error / result writers ---------------------------

    /**
     * Write the 16-byte error record at `recordPtr`:
     *   tag@0 | msg_ptr@4 | msg_len@8 | trap_subtag@12
     * Best-effort message-through-cabi_realloc; message is silently
     * dropped on allocation failure (tag preserved).
     */
    function writeErrorRecord(recordPtr, tag, msg, trapSubtag) {
        let msgPtr = 0;
        let msgLen = 0;
        if (msg && msg.length > 0) {
            const enc = new TextEncoder().encode(String(msg));
            const p = guestAlloc(enc.byteLength, 1);
            if (p !== 0) {
                writeBytesInto(p, enc);
                msgPtr = p;
                msgLen = enc.byteLength;
            }
        }
        const dv = view();
        dv.setUint32(recordPtr, tag >>> 0, true);
        dv.setUint32(recordPtr + 4, msgPtr >>> 0, true);
        dv.setUint32(recordPtr + 8, msgLen >>> 0, true);
        dv.setUint32(recordPtr + 12, trapSubtag >>> 0, true);
    }

    /** Write disc=1 (err) at ret_ptr, error record at ret_ptr+bodyOffset. */
    function writeResultErr(retPtr, bodyOffset, tag, msg, trapSubtag = 0) {
        view().setUint32(retPtr, 1, true);
        writeErrorRecord(retPtr + bodyOffset, tag, msg, trapSubtag);
    }

    /** Write disc=0 (ok) at ret_ptr — caller writes body separately. */
    function writeResultOkDisc(retPtr) {
        view().setUint32(retPtr, 0, true);
    }

    function writeInvalidHandle(retPtr, bodyOffset, site) {
        writeResultErr(
            retPtr, bodyOffset,
            HOST_ERR_INVALID_HANDLE,
            `${site}: invalid handle`, 0,
        );
    }

    // Diagnostic-style helpers — wording tracks core_engine.mjs::mkErr.
    function diag(tag, site, msg) {
        return { tag, msg: `${site}: ${msg}` };
    }

    // ----- transport handlers --------------------------------------------

    // host-engine-capabilities: func() -> u64
    // Bit 0 = multi-value, bit 1 = reference-types, bit 2 = bulk-memory.
    // MVP floor across V8/JSC/SM/Workerd.
    function hostEngineCapabilities() {
        return 0b111n;
    }

    // host-compile: func(bytes: list<u8>) -> result<module-handle, error>
    // wire: (i32 bytes_ptr, i32 bytes_len, i32 ret_ptr); ret 24B; body@8
    function hostCompile(bytesPtr, bytesLen, retPtr) {
        let src;
        try {
            src = readBytes(bytesPtr, bytesLen);
        } catch (e) {
            writeResultErr(retPtr, 8, HOST_ERR_INVALID,
                `host-compile: bytes out of bounds (${e.message ?? e})`, 0);
            return;
        }
        let module;
        try {
            // Sync — see module docstring §compile.
            module = new WebAssembly.Module(src);
        } catch (e) {
            writeResultErr(retPtr, 8, HOST_ERR_COMPILE,
                `host-compile: ${e.message ?? e}`, 0);
            return;
        }
        const handle = modules.insert({ module, bytes: src });
        writeResultOkDisc(retPtr);
        view().setBigUint64(retPtr + 8, BigInt(handle), true);
    }

    // host-instantiate: func(mh: module-handle) -> result<instance-handle, error>
    // wire: (i64 mh, i32 ret_ptr); ret 24B; body@8
    function hostInstantiate(mhRaw, retPtr) {
        const rec = modules.get(mhRaw);
        if (!rec) {
            writeInvalidHandle(retPtr, 8, "host-instantiate");
            return;
        }
        let instance;
        try {
            instance = new WebAssembly.Instance(rec.module, {});
        } catch (e) {
            writeResultErr(retPtr, 8, HOST_ERR_UNINSTANTIABLE,
                `host-instantiate: ${e.message ?? e}`, 0);
            return;
        }
        const handle = instances.insert({ instance, moduleHandle: mhRaw });
        writeResultOkDisc(retPtr);
        view().setBigUint64(retPtr + 8, BigInt(handle), true);
    }

    // host-instantiate-with-imports: func(mh, imports-frame: list<u8>)
    //   -> result<instance-handle, error>
    // wire: (i64 mh, i32 frame_ptr, i32 frame_len, i32 ret_ptr); ret 24B; body@8
    //
    // Non-empty imports-frame decoding matches the Rust lane's current
    // M11-era stance: return `unsupported-feature`. Dispatcher-frame
    // wiring analogous to core_engine.mjs is a follow-up (parity with
    // hosts/rust/src/primitives.rs::install_wit_transport).
    function hostInstantiateWithImports(mhRaw, _framePtr, frameLen, retPtr) {
        if (frameLen !== 0) {
            writeResultErr(retPtr, 8, HOST_ERR_UNSUPPORTED,
                "host-instantiate-with-imports: non-empty imports frame not yet wired on js host", 0);
            return;
        }
        const rec = modules.get(mhRaw);
        if (!rec) {
            writeInvalidHandle(retPtr, 8, "host-instantiate-with-imports");
            return;
        }
        let instance;
        try {
            instance = new WebAssembly.Instance(rec.module, {});
        } catch (e) {
            writeResultErr(retPtr, 8, HOST_ERR_UNINSTANTIABLE,
                `host-instantiate-with-imports: ${e.message ?? e}`, 0);
            return;
        }
        const handle = instances.insert({ instance, moduleHandle: mhRaw });
        writeResultOkDisc(retPtr);
        view().setBigUint64(retPtr + 8, BigInt(handle), true);
    }

    // host-instance-export-func: func(ih, name: string)
    //   -> result<func-handle, error>   (ok(0) when export is absent —
    //   caller checks handle, not disc; parity with rust/jvm lanes)
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret 24B; body@8
    function hostInstanceExportFunc(ihRaw, namePtr, nameLen, retPtr) {
        const rec = instances.get(ihRaw);
        if (!rec) {
            writeInvalidHandle(retPtr, 8, "host-instance-export-func");
            return;
        }
        const name = readString(namePtr, nameLen);
        const fn = rec.instance.exports[name];
        let handle = 0n;
        if (typeof fn === "function") {
            handle = funcs.insert({
                fn, name, instanceHandle: ihRaw,
                paramTags: [], resultTags: [],
            });
        }
        writeResultOkDisc(retPtr);
        view().setBigUint64(retPtr + 8, BigInt(handle), true);
    }

    // host-instance-export-memory: func(ih, name: string)
    //   -> result<memory-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret 24B; body@8
    function hostInstanceExportMemory(ihRaw, namePtr, nameLen, retPtr) {
        const rec = instances.get(ihRaw);
        if (!rec) {
            writeInvalidHandle(retPtr, 8, "host-instance-export-memory");
            return;
        }
        const name = readString(namePtr, nameLen);
        const mem = rec.instance.exports[name];
        let handle = 0n;
        if (mem instanceof WebAssembly.Memory) {
            handle = memories.insert(mem);
        }
        writeResultOkDisc(retPtr);
        view().setBigUint64(retPtr + 8, BigInt(handle), true);
    }

    // host-instance-export-table: func(ih, name) -> result<table-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret 24B; body@8
    function hostInstanceExportTable(ihRaw, namePtr, nameLen, retPtr) {
        const rec = instances.get(ihRaw);
        if (!rec) {
            writeInvalidHandle(retPtr, 8, "host-instance-export-table");
            return;
        }
        const name = readString(namePtr, nameLen);
        const tbl = rec.instance.exports[name];
        let handle = 0n;
        if (tbl instanceof WebAssembly.Table) {
            handle = tablesTbl.insert(tbl);
        }
        writeResultOkDisc(retPtr);
        view().setBigUint64(retPtr + 8, BigInt(handle), true);
    }

    // host-instance-export-global: func(ih, name) -> result<global-handle, error>
    // wire: (i64 ih, i32 name_ptr, i32 name_len, i32 ret_ptr); ret 24B; body@8
    function hostInstanceExportGlobal(ihRaw, namePtr, nameLen, retPtr) {
        const rec = instances.get(ihRaw);
        if (!rec) {
            writeInvalidHandle(retPtr, 8, "host-instance-export-global");
            return;
        }
        const name = readString(namePtr, nameLen);
        const glb = rec.instance.exports[name];
        let handle = 0n;
        if (glb instanceof WebAssembly.Global) {
            handle = globals.insert(glb);
        }
        writeResultOkDisc(retPtr);
        view().setBigUint64(retPtr + 8, BigInt(handle), true);
    }

    // host-func-type-of: func(fh) -> list<u8>
    // wire: (i64 fh, i32 ret_ptr); ret 8B (ptr, len)
    // Layout: u32 params_len | u32 results_len | u8 params... | u8 results...
    // Empty on missing handle (mirrors raw-wire `size == 0` sentinel).
    function hostFuncTypeOf(fhRaw, retPtr) {
        const dv = view();
        const rec = funcs.get(fhRaw);
        if (!rec) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const paramTags = rec.paramTags ?? [];
        const resultTags = rec.resultTags ?? [];
        const size = 8 + paramTags.length + resultTags.length;
        const listPtr = guestAlloc(size, 1);
        if (listPtr === 0) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const dv2 = view();
        dv2.setUint32(listPtr, paramTags.length, true);
        dv2.setUint32(listPtr + 4, resultTags.length, true);
        const b = bytesU8();
        for (let i = 0; i < paramTags.length; i++) b[listPtr + 8 + i] = paramTags[i];
        for (let i = 0; i < resultTags.length; i++) {
            b[listPtr + 8 + paramTags.length + i] = resultTags[i];
        }
        dv2.setUint32(retPtr, listPtr, true);
        dv2.setUint32(retPtr + 4, size, true);
    }

    // host-func-type-size: func(fh) -> u32
    function hostFuncTypeSize(fhRaw) {
        const rec = funcs.get(fhRaw);
        if (!rec) return 0;
        return (8 + (rec.paramTags?.length ?? 0) + (rec.resultTags?.length ?? 0)) >>> 0;
    }

    // host-call: func(fh, args-frame: list<u8>) -> result<list<u8>, error>
    // wire: (i64 fh, i32 args_ptr, i32 args_len, i32 ret_ptr); ret 20B; body@4
    function hostCall(fhRaw, argsPtr, argsLen, retPtr) {
        const rec = funcs.get(fhRaw);
        if (!rec) {
            writeInvalidHandle(retPtr, 4, "host-call");
            return;
        }
        let jsArgs;
        try {
            jsArgs = decodeArgsFrame(argsPtr, argsLen);
        } catch (e) {
            writeResultErr(retPtr, 4, HOST_ERR_INVALID,
                `host-call: ${e.message ?? e}`, 0);
            return;
        }
        let raw;
        try {
            raw = rec.fn(...jsArgs);
        } catch (e) {
            writeResultErr(retPtr, 4, HOST_ERR_TRAP,
                `host-call: ${e.message ?? e}`, HOST_TRAP_OTHER);
            return;
        }
        let results;
        if (raw === undefined) results = [];
        else if (Array.isArray(raw)) results = raw;
        else results = [raw];
        // Best-effort tag inference — matches primitives.mjs::host_call.
        // A real impl would use the recorded resultTags; today they are
        // empty until type-reflection lands, so infer per-value.
        const resultTags = results.map((v) => inferValueTag(v));
        const listLen = 4 + results.length * 24;
        const listPtr = guestAlloc(listLen, 8);
        if (listPtr === 0 && listLen !== 0) {
            writeResultErr(retPtr, 4, HOST_ERR_IO,
                "host-call: cabi_realloc failed for result frame", 0);
            return;
        }
        const dv = view();
        dv.setUint32(listPtr, results.length, true);
        for (let i = 0; i < results.length; i++) {
            const [tag, lo, hi] = encodeValueTagLoHi(resultTags[i], results[i]);
            const entry = listPtr + 4 + i * 24;
            dv.setUint32(entry, tag, true);
            dv.setUint32(entry + 4, 0, true);
            dv.setBigUint64(entry + 8, lo, true);
            dv.setBigUint64(entry + 16, hi, true);
        }
        writeResultOkDisc(retPtr);
        dv.setUint32(retPtr + 4, listPtr, true);
        dv.setUint32(retPtr + 8, listLen, true);
    }

    // host-create-host-func: func(cb: u64, ty: list<u8>)
    //   -> result<func-handle, error>
    // wire: (i64 cb, i32 ty_ptr, i32 ty_len, i32 ret_ptr); ret 24B; body@8
    // Parity with the Rust lane's current stub — no callback dispatcher
    // wired on this host, so surface HOST_ERR_UNSUPPORTED.
    function hostCreateHostFunc(_cb, _tyPtr, _tyLen, retPtr) {
        writeResultErr(retPtr, 8, HOST_ERR_UNSUPPORTED,
            "host-create-host-func: no callback dispatcher wired on js host", 0);
    }

    // Wall-27b two-tier dispatch sibling — this js-cm host has no
    // callback dispatcher wired at all, so the suspending mint surfaces
    // the same UNSUPPORTED as the sync one.
    function hostCreateHostFuncSuspending(_cb, _tyPtr, _tyLen, retPtr) {
        writeResultErr(retPtr, 8, HOST_ERR_UNSUPPORTED,
            "host-create-host-func-suspending: no callback dispatcher wired on js host", 0);
    }

    // ----- Memory ---------------------------------------------------------

    // host-memory-type-of: func(mh) -> list<u8>
    // wire: (i64 mh, i32 ret_ptr); ret 8B (ptr, len)
    // Encoded layout: u64 min | u64 max | u8 has_max | u8 shared | u8 is64 | 5 pad = 24B
    function hostMemoryTypeOf(mhRaw, retPtr) {
        const dv = view();
        const size = 24;
        const listPtr = guestAlloc(size, 8);
        if (listPtr === 0) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const mem = memories.get(mhRaw);
        const dv2 = view();
        if (!mem) {
            dv2.setBigUint64(listPtr, 0n, true);
            dv2.setBigUint64(listPtr + 8, 0n, true);
            bytesU8()[listPtr + 16] = 0;
            bytesU8()[listPtr + 17] = 0;
            bytesU8()[listPtr + 18] = 0;
        } else {
            const pages = BigInt(Math.floor(mem.buffer.byteLength / 65536));
            dv2.setBigUint64(listPtr, pages, true);
            dv2.setBigUint64(listPtr + 8, 0n, true);
            const b = bytesU8();
            b[listPtr + 16] = 0;
            b[listPtr + 17] = 0;
            b[listPtr + 18] = 0;
        }
        dv2.setUint32(retPtr, listPtr, true);
        dv2.setUint32(retPtr + 4, size, true);
    }

    // host-memory-size-pages: func(mh) -> u64
    function hostMemorySizePages(mhRaw) {
        const mem = memories.get(mhRaw);
        if (!mem) return 0n;
        return BigInt(Math.floor(mem.buffer.byteLength / 65536));
    }

    // host-memory-grow: func(mh, delta: u64) -> result<u64, error>
    // wire: (i64 mh, i64 delta, i32 ret_ptr); ret 24B; body@8
    function hostMemoryGrow(mhRaw, deltaPages, retPtr) {
        const mem = memories.get(mhRaw);
        if (!mem) {
            writeInvalidHandle(retPtr, 8, "host-memory-grow");
            return;
        }
        let before;
        try {
            before = mem.grow(Number(deltaPages));
        } catch (e) {
            writeResultErr(retPtr, 8, HOST_ERR_IO,
                `host-memory-grow: ${e.message ?? e}`, 0);
            return;
        }
        writeResultOkDisc(retPtr);
        view().setBigUint64(retPtr + 8, BigInt(before), true);
    }

    // host-memory-read: func(mh, offset: u64, length: u64)
    //   -> result<list<u8>, error>
    // wire: (i64 mh, i64 offset, i64 length, i32 ret_ptr); ret 20B; body@4
    function hostMemoryRead(mhRaw, offset, length, retPtr) {
        const mem = memories.get(mhRaw);
        if (!mem) {
            writeInvalidHandle(retPtr, 4, "host-memory-read");
            return;
        }
        const off = Number(offset);
        const len = Number(length);
        const end = off + len;
        if (end > mem.buffer.byteLength) {
            writeResultErr(retPtr, 4, HOST_ERR_TRAP,
                "host-memory-read: out of bounds", HOST_TRAP_MEMORY_OUT_OF_BOUNDS);
            return;
        }
        let listPtr = 0;
        if (len > 0) {
            listPtr = guestAlloc(len, 1);
            if (listPtr === 0) {
                writeResultErr(retPtr, 4, HOST_ERR_IO,
                    "host-memory-read: cabi_realloc failed", 0);
                return;
            }
            const src = new Uint8Array(mem.buffer, off, len);
            writeBytesInto(listPtr, src);
        }
        writeResultOkDisc(retPtr);
        const dv = view();
        dv.setUint32(retPtr + 4, listPtr, true);
        dv.setUint32(retPtr + 8, len, true);
    }

    // host-memory-write: func(mh, offset: u64, src: list<u8>) -> result<_, error>
    // wire: (i64 mh, i64 offset, i32 src_ptr, i32 src_len, i32 ret_ptr); ret 20B; body@4
    function hostMemoryWrite(mhRaw, offset, srcPtr, srcLen, retPtr) {
        const mem = memories.get(mhRaw);
        if (!mem) {
            writeInvalidHandle(retPtr, 4, "host-memory-write");
            return;
        }
        const off = Number(offset);
        if (off + srcLen > mem.buffer.byteLength) {
            writeResultErr(retPtr, 4, HOST_ERR_TRAP,
                "host-memory-write: out of bounds", HOST_TRAP_MEMORY_OUT_OF_BOUNDS);
            return;
        }
        const src = bytesU8().subarray(srcPtr, srcPtr + srcLen);
        try {
            new Uint8Array(mem.buffer, off, srcLen).set(src);
        } catch (e) {
            writeResultErr(retPtr, 4, HOST_ERR_IO,
                `host-memory-write: ${e.message ?? e}`, 0);
            return;
        }
        writeResultOkDisc(retPtr);
    }

    // ----- Typed memory read/write helpers -------------------------------

    function readTypedU(mhRaw, offset, width, reader, retPtr, isU64) {
        const bodyOffset = isU64 ? 8 : 4;
        const mem = memories.get(mhRaw);
        if (!mem) {
            writeInvalidHandle(retPtr, bodyOffset, "host-memory-read-typed");
            return;
        }
        const off = Number(offset);
        if (off + width > mem.buffer.byteLength) {
            writeResultErr(retPtr, bodyOffset, HOST_ERR_TRAP,
                "host-memory-read: out of bounds", HOST_TRAP_MEMORY_OUT_OF_BOUNDS);
            return;
        }
        const dv2 = new DataView(mem.buffer);
        const v = reader(dv2, off);
        writeResultOkDisc(retPtr);
        if (isU64) {
            view().setBigUint64(retPtr + 8, typeof v === "bigint" ? v : BigInt(v), true);
        } else if (width === 4 && typeof v === "number" && !Number.isInteger(v)) {
            // f32 result — reader returned Number; write as float
            view().setFloat32(retPtr + 4, v, true);
        } else {
            view().setUint32(retPtr + 4, v >>> 0, true);
        }
    }

    function writeTypedU(mhRaw, offset, width, writer, retPtr) {
        const mem = memories.get(mhRaw);
        if (!mem) {
            writeInvalidHandle(retPtr, 4, "host-memory-write-typed");
            return;
        }
        const off = Number(offset);
        if (off + width > mem.buffer.byteLength) {
            writeResultErr(retPtr, 4, HOST_ERR_TRAP,
                "host-memory-write: out of bounds", HOST_TRAP_MEMORY_OUT_OF_BOUNDS);
            return;
        }
        try {
            writer(new DataView(mem.buffer), off);
        } catch (e) {
            writeResultErr(retPtr, 4, HOST_ERR_IO,
                `host-memory-write: ${e.message ?? e}`, 0);
            return;
        }
        writeResultOkDisc(retPtr);
    }

    // Note: for f32/f64 the ret body is at offset 4 / 8 respectively.
    function hostMemoryReadU8(mh, off, ret)  { readTypedU(mh, off, 1, (dv,o) => dv.getUint8(o), ret, false); }
    function hostMemoryReadU16(mh, off, ret) { readTypedU(mh, off, 2, (dv,o) => dv.getUint16(o, true), ret, false); }
    function hostMemoryReadU32(mh, off, ret) { readTypedU(mh, off, 4, (dv,o) => dv.getUint32(o, true), ret, false); }
    function hostMemoryReadU64(mh, off, ret) { readTypedU(mh, off, 8, (dv,o) => dv.getBigUint64(o, true), ret, true); }
    function hostMemoryReadF32(mh, off, ret) {
        // result<f32, error> is 20B: disc@0, body@4
        const mem = memories.get(mh);
        if (!mem) { writeInvalidHandle(ret, 4, "host-memory-read-f32"); return; }
        const o = Number(off);
        if (o + 4 > mem.buffer.byteLength) {
            writeResultErr(ret, 4, HOST_ERR_TRAP,
                "host-memory-read-f32: out of bounds", HOST_TRAP_MEMORY_OUT_OF_BOUNDS);
            return;
        }
        const v = new DataView(mem.buffer).getFloat32(o, true);
        writeResultOkDisc(ret);
        view().setFloat32(ret + 4, v, true);
    }
    function hostMemoryReadF64(mh, off, ret) {
        // result<f64, error> is 24B: disc@0, pad, body@8
        const mem = memories.get(mh);
        if (!mem) { writeInvalidHandle(ret, 8, "host-memory-read-f64"); return; }
        const o = Number(off);
        if (o + 8 > mem.buffer.byteLength) {
            writeResultErr(ret, 8, HOST_ERR_TRAP,
                "host-memory-read-f64: out of bounds", HOST_TRAP_MEMORY_OUT_OF_BOUNDS);
            return;
        }
        const v = new DataView(mem.buffer).getFloat64(o, true);
        writeResultOkDisc(ret);
        view().setFloat64(ret + 8, v, true);
    }

    function hostMemoryWriteU8(mh, off, v, ret)  { writeTypedU(mh, off, 1, (dv,o) => dv.setUint8(o, v & 0xff), ret); }
    function hostMemoryWriteU16(mh, off, v, ret) { writeTypedU(mh, off, 2, (dv,o) => dv.setUint16(o, v & 0xffff, true), ret); }
    function hostMemoryWriteU32(mh, off, v, ret) { writeTypedU(mh, off, 4, (dv,o) => dv.setUint32(o, v >>> 0, true), ret); }
    function hostMemoryWriteU64(mh, off, v, ret) {
        writeTypedU(mh, off, 8, (dv,o) => dv.setBigUint64(o, typeof v === "bigint" ? v : BigInt(v), true), ret);
    }
    function hostMemoryWriteF32(mh, off, v, ret) { writeTypedU(mh, off, 4, (dv,o) => dv.setFloat32(o, Number(v), true), ret); }
    function hostMemoryWriteF64(mh, off, v, ret) { writeTypedU(mh, off, 8, (dv,o) => dv.setFloat64(o, Number(v), true), ret); }

    // ----- Tables ---------------------------------------------------------

    // host-table-type-of: func(th) -> list<u8>
    // wire: (i64 th, i32 ret_ptr); ret 8B (ptr, len)
    // Encoded layout: u8 element | u8 has_max | 2 pad | u32 min | u32 max = 12B
    function hostTableTypeOf(thRaw, retPtr) {
        const dv = view();
        const size = 12;
        const listPtr = guestAlloc(size, 4);
        if (listPtr === 0) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const dv2 = view();
        const b = bytesU8();
        const t = tablesTbl.get(thRaw);
        if (!t) {
            b[listPtr] = HOST_VT_FUNCREF;
            b[listPtr + 1] = 0;
            dv2.setUint32(listPtr + 4, 0, true);
            dv2.setUint32(listPtr + 8, 0, true);
        } else {
            b[listPtr] = HOST_VT_FUNCREF;
            b[listPtr + 1] = 0;
            dv2.setUint32(listPtr + 4, t.length >>> 0, true);
            dv2.setUint32(listPtr + 8, 0, true);
        }
        dv2.setUint32(retPtr, listPtr, true);
        dv2.setUint32(retPtr + 4, size, true);
    }

    function hostTableSize(thRaw) {
        const t = tablesTbl.get(thRaw);
        return t ? (t.length >>> 0) : 0;
    }

    // host-table-grow / host-table-get / host-table-set:
    // funcref/externref construction across the WIT boundary — deferred
    // (parity with core_engine.mjs and hosts/rust/src/primitives.rs).
    function hostTableGrow(_th, _delta, _tag, _lo, _hi, retPtr) {
        writeResultErr(retPtr, 4, HOST_ERR_UNSUPPORTED,
            "host-table-grow: funcref/externref construction not implemented on js host", 0);
    }
    function hostTableGet(_th, _index, retPtr) {
        writeResultErr(retPtr, 4, HOST_ERR_UNSUPPORTED,
            "host-table-get: funcref/externref don't cross the WIT boundary on js host", 0);
    }
    function hostTableSet(_th, _index, _tag, _lo, _hi, retPtr) {
        writeResultErr(retPtr, 4, HOST_ERR_UNSUPPORTED,
            "host-table-set: funcref/externref construction not implemented on js host", 0);
    }

    // ----- Globals --------------------------------------------------------

    // host-global-type-of: func(gh) -> u64  (raw wire: (mutable<<8) | tag)
    function hostGlobalTypeOf(_ghRaw) {
        // No baseline JS API to reflect global type — return zero (i32 immutable).
        return 0n;
    }

    // host-global-get: func(gh) -> list<u8>
    // wire: (i64 gh, i32 ret_ptr); ret 8B (ptr, len)
    // Encoded value-frame entry: u32 tag | u32 pad | u64 lo | u64 hi = 24B
    function hostGlobalGet(ghRaw, retPtr) {
        const dv = view();
        const size = 24;
        const listPtr = guestAlloc(size, 8);
        if (listPtr === 0) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const g = globals.get(ghRaw);
        const dv2 = view();
        if (!g) {
            dv2.setUint32(listPtr, HOST_VT_I32, true);
            dv2.setUint32(listPtr + 4, 0, true);
            dv2.setBigUint64(listPtr + 8, 0n, true);
            dv2.setBigUint64(listPtr + 16, 0n, true);
        } else {
            const raw = g.value;
            const [tag, lo, hi] = encodeValueTagLoHi(inferValueTag(raw), raw);
            dv2.setUint32(listPtr, tag, true);
            dv2.setUint32(listPtr + 4, 0, true);
            dv2.setBigUint64(listPtr + 8, lo, true);
            dv2.setBigUint64(listPtr + 16, hi, true);
        }
        dv2.setUint32(retPtr, listPtr, true);
        dv2.setUint32(retPtr + 4, size, true);
    }

    // host-global-set: func(gh, tag: u32, lo: u64, hi: u64) -> result<_, error>
    // wire: (i64 gh, i32 tag, i64 lo, i64 hi, i32 ret_ptr); ret 20B; err@4
    function hostGlobalSet(ghRaw, tag, lo, _hi, retPtr) {
        const g = globals.get(ghRaw);
        if (!g) {
            writeInvalidHandle(retPtr, 4, "host-global-set");
            return;
        }
        try {
            g.value = decodeValueLoHi(tag >>> 0, lo, _hi);
        } catch (e) {
            writeResultErr(retPtr, 4, HOST_ERR_INVALID,
                `host-global-set: ${e.message ?? e}`, 0);
            return;
        }
        writeResultOkDisc(retPtr);
    }

    // ----- Resource release ----------------------------------------------

    function hostReleaseModule(h, retPtr)   { modules.remove(h);   writeResultOkDisc(retPtr); }
    function hostReleaseInstance(h, retPtr) { instances.remove(h); writeResultOkDisc(retPtr); }
    function hostReleaseFunc(h, retPtr)     { funcs.remove(h);     writeResultOkDisc(retPtr); }
    function hostReleaseMemory(h, retPtr)   { memories.remove(h);  writeResultOkDisc(retPtr); }
    function hostReleaseTable(h, retPtr)    { tablesTbl.remove(h); writeResultOkDisc(retPtr); }
    function hostReleaseGlobal(h, retPtr)   { globals.remove(h);   writeResultOkDisc(retPtr); }

    // ----- Module introspection ------------------------------------------

    function hostModuleImportsCount(mhRaw) {
        const rec = modules.get(mhRaw);
        if (!rec) return 0;
        return WebAssembly.Module.imports(rec.module).length >>> 0;
    }
    function hostModuleExportsCount(mhRaw) {
        const rec = modules.get(mhRaw);
        if (!rec) return 0;
        return WebAssembly.Module.exports(rec.module).length >>> 0;
    }

    // host-module-import-at: func(mh, index: u32) -> list<u8>
    // wire: (i64 mh, i32 index, i32 ret_ptr); ret 8B (ptr, len)
    // Payload layout: u32 mod_len | u32 name_len | u32 kind_tag | u32 payload_len
    //                 | mod_bytes | name_bytes  (payload_len == 0 today)
    function hostModuleImportAt(mhRaw, index, retPtr) {
        const dv = view();
        const rec = modules.get(mhRaw);
        if (!rec) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const imports = WebAssembly.Module.imports(rec.module);
        if (index < 0 || index >= imports.length) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const imp = imports[index];
        const modBytes = new TextEncoder().encode(imp.module);
        const nameBytes = new TextEncoder().encode(imp.name);
        const kindTag = kindTagFromString(imp.kind);
        const size = 16 + modBytes.byteLength + nameBytes.byteLength;
        const listPtr = guestAlloc(size, 1);
        if (listPtr === 0) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const dv2 = view();
        dv2.setUint32(listPtr, modBytes.byteLength, true);
        dv2.setUint32(listPtr + 4, nameBytes.byteLength, true);
        dv2.setUint32(listPtr + 8, kindTag, true);
        dv2.setUint32(listPtr + 12, 0, true);
        const b = bytesU8();
        b.set(modBytes, listPtr + 16);
        b.set(nameBytes, listPtr + 16 + modBytes.byteLength);
        dv2.setUint32(retPtr, listPtr, true);
        dv2.setUint32(retPtr + 4, size, true);
    }

    // host-module-export-at: func(mh, index: u32) -> list<u8>
    // wire: (i64 mh, i32 index, i32 ret_ptr); ret 8B (ptr, len)
    // Payload layout: u32 name_len | u32 kind_tag | u32 payload_len | name_bytes
    function hostModuleExportAt(mhRaw, index, retPtr) {
        const dv = view();
        const rec = modules.get(mhRaw);
        if (!rec) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const exps = WebAssembly.Module.exports(rec.module);
        if (index < 0 || index >= exps.length) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const exp = exps[index];
        const nameBytes = new TextEncoder().encode(exp.name);
        const kindTag = kindTagFromString(exp.kind);
        const size = 12 + nameBytes.byteLength;
        const listPtr = guestAlloc(size, 1);
        if (listPtr === 0) {
            dv.setUint32(retPtr, 0, true);
            dv.setUint32(retPtr + 4, 0, true);
            return;
        }
        const dv2 = view();
        dv2.setUint32(listPtr, nameBytes.byteLength, true);
        dv2.setUint32(listPtr + 4, kindTag, true);
        dv2.setUint32(listPtr + 8, 0, true);
        bytesU8().set(nameBytes, listPtr + 12);
        dv2.setUint32(retPtr, listPtr, true);
        dv2.setUint32(retPtr + 4, size, true);
    }

    // ----- embedder-callbacks::host-call ---------------------------------

    // host-call: func(provider-handle: u32, func-idx: u32, args: list<u8>)
    //   -> result<list<u8>, string>
    // wire: (i32 provider, i32 func, i32 args_ptr, i32 args_len, i32 ret_ptr);
    // ret 12B — disc@0, body@4 (list ptr+len)
    function embedderCallbacksHostCall(providerHandle, funcIdx, argsPtr, argsLen, retPtr) {
        const slot = hostCallbacks.get(providerHandle >>> 0);
        const dispatcher = slot?.dispatcher
            ?? (providerRegistry
                ? providerRegistry.getDispatcher?.(providerHandle >>> 0)
                : null);
        if (!dispatcher) {
            writeEmbedderCallbackErr(
                retPtr,
                `embedder-callbacks::host-call: no dispatcher for provider ${providerHandle}`,
            );
            return;
        }
        let argsBytes;
        try {
            argsBytes = readBytes(argsPtr, argsLen);
        } catch (e) {
            writeEmbedderCallbackErr(retPtr,
                `embedder-callbacks::host-call: args out of bounds (${e.message ?? e})`);
            return;
        }
        let result;
        try {
            result = dispatcher(funcIdx >>> 0, argsBytes);
        } catch (e) {
            writeEmbedderCallbackErr(retPtr,
                `embedder-callbacks::host-call: dispatcher threw: ${e.message ?? e}`);
            return;
        }
        if (result && result.err) {
            writeEmbedderCallbackErr(retPtr, String(result.err));
            return;
        }
        const ok = (result && result.ok) ?? new Uint8Array(0);
        let listPtr = 0;
        if (ok.byteLength > 0) {
            listPtr = guestAlloc(ok.byteLength, 1);
            if (listPtr === 0) {
                writeEmbedderCallbackErr(retPtr,
                    "embedder-callbacks::host-call: cabi_realloc failed for result");
                return;
            }
            writeBytesInto(listPtr, ok);
        }
        writeResultOkDisc(retPtr);
        const dv = view();
        dv.setUint32(retPtr + 4, listPtr, true);
        dv.setUint32(retPtr + 8, ok.byteLength, true);
    }

    // result<list<u8>, string> — 12B ret area: disc@0, str_ptr@4, str_len@8
    function writeEmbedderCallbackErr(retPtr, message) {
        const enc = new TextEncoder().encode(String(message));
        let msgPtr = 0;
        let msgLen = 0;
        if (enc.byteLength > 0) {
            const p = guestAlloc(enc.byteLength, 1);
            if (p !== 0) {
                writeBytesInto(p, enc);
                msgPtr = p;
                msgLen = enc.byteLength;
            }
        }
        const dv = view();
        dv.setUint32(retPtr, 1, true);
        dv.setUint32(retPtr + 4, msgPtr, true);
        dv.setUint32(retPtr + 8, msgLen, true);
    }

    // ----- args/results codec (host-call frame) --------------------------

    // Args-frame: u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } * count
    function decodeArgsFrame(ptr, len) {
        if (len === 0) return [];
        const dv = view();
        const count = dv.getUint32(ptr, true);
        const out = new Array(count);
        for (let i = 0; i < count; i++) {
            const entry = ptr + 4 + i * 24;
            const tag = dv.getUint32(entry, true);
            const lo = dv.getBigUint64(entry + 8, true);
            const hi = dv.getBigUint64(entry + 16, true);
            out[i] = decodeValueLoHi(tag, lo, hi);
        }
        return out;
    }

    function decodeValueLoHi(tag, lo, hi) {
        switch (tag) {
            case HOST_VT_I32: return Number(lo & 0xffffffffn) | 0;
            case HOST_VT_I64: return BigInt.asIntN(64, lo);
            case HOST_VT_F32: {
                const b = new ArrayBuffer(4);
                new DataView(b).setUint32(0, Number(lo & 0xffffffffn), true);
                return new DataView(b).getFloat32(0, true);
            }
            case HOST_VT_F64: {
                const b = new ArrayBuffer(8);
                new DataView(b).setBigUint64(0, lo, true);
                return new DataView(b).getFloat64(0, true);
            }
            case HOST_VT_V128: return [lo, hi];
            case HOST_VT_FUNCREF:
            case HOST_VT_EXTERNREF:
                if (lo === 0n) return null;
                throw new Error(`funcref/externref across the WIT boundary — deferred`);
            default:
                throw new Error(`decodeValueLoHi: unknown tag ${tag}`);
        }
    }

    function encodeValueTagLoHi(tag, jsValue) {
        const buf = new ArrayBuffer(8);
        const dv = new DataView(buf);
        let lo = 0n;
        const hi = 0n;
        switch (tag) {
            case HOST_VT_I32:
                dv.setUint32(0, (jsValue | 0) >>> 0, true);
                lo = dv.getBigUint64(0, true);
                break;
            case HOST_VT_I64:
                lo = BigInt.asUintN(64, typeof jsValue === "bigint" ? jsValue : BigInt(jsValue));
                break;
            case HOST_VT_F32:
                dv.setFloat32(0, Number(jsValue), true);
                lo = BigInt(dv.getUint32(0, true));
                break;
            case HOST_VT_F64:
                dv.setFloat64(0, Number(jsValue), true);
                lo = dv.getBigUint64(0, true);
                break;
            case HOST_VT_V128:
                if (Array.isArray(jsValue) && jsValue.length === 2) {
                    return [tag, BigInt(jsValue[0]), BigInt(jsValue[1])];
                }
                break;
            case HOST_VT_FUNCREF:
            case HOST_VT_EXTERNREF:
                lo = 0n;
                break;
            default:
                throw new Error(`encodeValueTagLoHi: unsupported tag ${tag}`);
        }
        return [tag, lo, hi];
    }

    function inferValueTag(v) {
        if (typeof v === "bigint") return HOST_VT_I64;
        if (typeof v === "number") {
            if (Number.isInteger(v)) return HOST_VT_I32;
            return HOST_VT_F64;
        }
        if (Array.isArray(v) && v.length === 2) return HOST_VT_V128;
        return HOST_VT_I32;
    }

    // ----- bag assembly ---------------------------------------------------

    const transportBag = {
        "host-engine-capabilities": hostEngineCapabilities,
        "host-compile": hostCompile,
        "host-instantiate": hostInstantiate,
        "host-instantiate-with-imports": hostInstantiateWithImports,
        "host-instance-export-func": hostInstanceExportFunc,
        "host-instance-export-memory": hostInstanceExportMemory,
        "host-instance-export-table": hostInstanceExportTable,
        "host-instance-export-global": hostInstanceExportGlobal,
        "host-func-type-of": hostFuncTypeOf,
        "host-func-type-size": hostFuncTypeSize,
        "host-call": hostCall,
        "host-create-host-func": hostCreateHostFunc,
        "host-create-host-func-suspending": hostCreateHostFuncSuspending,

        "host-memory-type-of": hostMemoryTypeOf,
        "host-memory-size-pages": hostMemorySizePages,
        "host-memory-grow": hostMemoryGrow,
        "host-memory-read": hostMemoryRead,
        "host-memory-write": hostMemoryWrite,
        "host-memory-read-u8": hostMemoryReadU8,
        "host-memory-read-u16": hostMemoryReadU16,
        "host-memory-read-u32": hostMemoryReadU32,
        "host-memory-read-u64": hostMemoryReadU64,
        "host-memory-read-f32": hostMemoryReadF32,
        "host-memory-read-f64": hostMemoryReadF64,
        "host-memory-write-u8": hostMemoryWriteU8,
        "host-memory-write-u16": hostMemoryWriteU16,
        "host-memory-write-u32": hostMemoryWriteU32,
        "host-memory-write-u64": hostMemoryWriteU64,
        "host-memory-write-f32": hostMemoryWriteF32,
        "host-memory-write-f64": hostMemoryWriteF64,

        "host-table-type-of": hostTableTypeOf,
        "host-table-size": hostTableSize,
        "host-table-grow": hostTableGrow,
        "host-table-get": hostTableGet,
        "host-table-set": hostTableSet,

        "host-global-type-of": hostGlobalTypeOf,
        "host-global-get": hostGlobalGet,
        "host-global-set": hostGlobalSet,

        "host-release-module": hostReleaseModule,
        "host-release-instance": hostReleaseInstance,
        "host-release-func": hostReleaseFunc,
        "host-release-memory": hostReleaseMemory,
        "host-release-table": hostReleaseTable,
        "host-release-global": hostReleaseGlobal,

        "host-module-imports-count": hostModuleImportsCount,
        "host-module-exports-count": hostModuleExportsCount,
        "host-module-import-at": hostModuleImportAt,
        "host-module-export-at": hostModuleExportAt,
    };

    const embedderCallbacksBag = {
        "host-call": embedderCallbacksHostCall,
    };

    const bags = {
        [WIT_MODULE_TRANSPORT]: transportBag,
        [WIT_MODULE_EMBEDDER_CALLBACKS]: embedderCallbacksBag,
    };

    /**
     * Wire the guest's exports so the handlers can reach memory and
     * synthesise Canonical-ABI list<u8> return values via cabi_realloc.
     * Idempotent — safe to call after every instantiation.
     */
    function attach(instance) {
        guest.memory = instance.exports.memory ?? null;
        const r = instance.exports.cabi_realloc;
        guest.cabiRealloc = typeof r === "function"
            ? (a, b, c, d) => r(a >>> 0, b >>> 0, c >>> 0, d >>> 0)
            : null;
        return instance;
    }

    function registerHostCallback(providerHandle, dispatcher) {
        const key = providerHandle >>> 0;
        const existing = hostCallbacks.get(key);
        // Preserve any memory context an earlier `attachMemory(...)`
        // stashed on the slot — same replace-vs-additive discipline
        // as `RuntimeState::attach_host_provider_memory` in
        // crates/wasmcm-runtime-guest.
        hostCallbacks.set(key, {
            dispatcher,
            memory: existing?.memory ?? null,
        });
    }

    /**
     * Attach a Holdout-3.5 memory-mode context to an already-registered
     * host-provider slot. Companion to
     * `wasmos:host/embedder-api.host-provider.attach-memory` on the
     * WIT surface (and to `wasmcm_host_provider_attach_memory` on the
     * raw-extern wire): stashes `{memory, realloc, stringEncoding}` on
     * the provider slot so the guest-side canon-lower trampoline can
     * reach it when no opts-derived context is available.
     *
     * Returns `true` on success, `false` if `providerHandle` is not
     * registered — mirrors the runtime-guest's
     * `attach_memory_on_unknown_handle_returns_false` semantics.
     * `ctx` is normalised via `normalizeMemoryContext` — pass a plain
     * object `{memory, realloc, stringEncoding}` with `bigint`
     * (or safe-integer `number`) handles.
     */
    function attachMemory(providerHandle, ctx) {
        const key = providerHandle >>> 0;
        const slot = hostCallbacks.get(key);
        if (!slot) return false;
        slot.memory = normalizeMemoryContext(ctx);
        return true;
    }

    /** Read the currently-attached memory context (or `null`). */
    function getProviderMemory(providerHandle) {
        const slot = hostCallbacks.get(providerHandle >>> 0);
        return slot?.memory ?? null;
    }

    return {
        bags,
        attach,
        registerHostCallback,
        attachMemory,
        getProviderMemory,
        _internal: {
            tables: { modules, instances, funcs, memories, tables: tablesTbl, globals },
            hostCallbacks,
            guestBox: guest,
        },
    };
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function kindTagFromString(kind) {
    switch (kind) {
        case "function": return 0;
        case "memory": return 1;
        case "table": return 2;
        case "global": return 3;
        default: return 0;
    }
}
