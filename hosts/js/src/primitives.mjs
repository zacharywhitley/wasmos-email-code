import { makeHandleTable } from "./handle-tables.mjs";
import {
    HOST_OK,
    HOST_ERR_INVALID,
    HOST_ERR_INVALID_HANDLE,
    HOST_ERR_UNLINKABLE,
    HOST_ERR_COMPILE,
    HOST_ERR_TRAP,
    HOST_ERR_IO,
    HOST_ERR_UNSUPPORTED,
    HOST_TRAP_OTHER,
    HOST_VT_I32,
    HOST_VT_I64,
    HOST_VT_F32,
    HOST_VT_F64,
    HOST_VT_V128,
    HOST_VT_FUNCREF,
    HOST_VT_EXTERNREF,
    writeErrSlot,
} from "./errors.mjs";

const utf8 = new TextDecoder("utf-8", { fatal: false });

export function createPrimitives(memoryBox, options = {}) {
    // ADR-006 embedder-callbacks/host-call dispatcher. When absent,
    // wasmcm_host_call returns UNSUPPORTED (matches the 141ebb1 stub).
    const providerRegistry = options.providerRegistry ?? null;
    const modules = makeHandleTable();
    const instances = makeHandleTable();
    const funcs = makeHandleTable();
    const memories = makeHandleTable();
    const tables = makeHandleTable();
    const globals = makeHandleTable();

    function view() {
        const mem = memoryBox.memory;
        if (!mem) throw new Error("wasmcm-host-shim: memory not attached yet");
        return new DataView(mem.buffer);
    }
    function bytes() {
        const mem = memoryBox.memory;
        if (!mem) throw new Error("wasmcm-host-shim: memory not attached yet");
        return new Uint8Array(mem.buffer);
    }
    function readBytes(ptr, len) {
        return bytes().slice(ptr, ptr + len);
    }
    function readString(ptr, len) {
        return utf8.decode(bytes().subarray(ptr, ptr + len));
    }
    function writeBytes(ptr, src) {
        bytes().set(src, ptr);
    }

    function clearErr(errPtr) {
        if (errPtr !== 0) writeErrSlot(view(), errPtr, HOST_OK);
    }

    // Args-frame decoder for host_call:
    //   u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } * count
    function decodeArgsFrame(ptr, len) {
        if (len === 0) return [];
        const dv = view();
        const count = dv.getUint32(ptr, true);
        const args = new Array(count);
        for (let i = 0; i < count; i++) {
            const entry = ptr + 4 + i * 24;
            const tag = dv.getUint32(entry, true);
            const lo = dv.getBigUint64(entry + 8, true);
            const hi = dv.getBigUint64(entry + 16, true);
            args[i] = decodeValue(tag, lo, hi);
        }
        return args;
    }
    function decodeValue(tag, lo, hi) {
        switch (tag) {
            case HOST_VT_I32: {
                const raw = Number(lo & 0xffffffffn);
                return raw | 0;
            }
            case HOST_VT_I64:
                return BigInt.asIntN(64, lo);
            case HOST_VT_F32: {
                const dv = new DataView(new ArrayBuffer(4));
                dv.setUint32(0, Number(lo & 0xffffffffn), true);
                return dv.getFloat32(0, true);
            }
            case HOST_VT_F64: {
                const dv = new DataView(new ArrayBuffer(8));
                dv.setBigUint64(0, lo, true);
                return dv.getFloat64(0, true);
            }
            case HOST_VT_V128:
                return [lo, hi];
            case HOST_VT_FUNCREF:
                return lo === 0n ? null : funcs.get(lo);
            case HOST_VT_EXTERNREF:
                return lo === 0n ? null : lo;
            default:
                throw new Error(`unknown value tag: ${tag}`);
        }
    }

    function coreValTypeToTag(t) {
        if (t === "i32") return HOST_VT_I32;
        if (t === "i64") return HOST_VT_I64;
        if (t === "f32") return HOST_VT_F32;
        if (t === "f64") return HOST_VT_F64;
        if (t === "v128") return HOST_VT_V128;
        if (t === "funcref" || t === "anyfunc") return HOST_VT_FUNCREF;
        if (t === "externref") return HOST_VT_EXTERNREF;
        throw new Error(`unknown core val type: ${t}`);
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
                lo = BigInt.asUintN(64, BigInt(jsValue));
                break;
            case HOST_VT_F32:
                dv.setFloat32(0, Number(jsValue), true);
                lo = BigInt(dv.getUint32(0, true));
                break;
            case HOST_VT_F64:
                dv.setFloat64(0, Number(jsValue), true);
                lo = dv.getBigUint64(0, true);
                break;
            default:
                throw new Error(`encode: unsupported tag ${tag}`);
        }
        return [tag, lo, hi];
    }

    // Result-frame writer. Allocates a plain JS buffer, then copies
    // into guest memory at a scratch position obtained via wasmcm_alloc.
    // For MVP we require the caller to have supplied a wasmcm_alloc
    // export via memoryBox.alloc — otherwise fall back to writing at
    // a fixed high offset (fragile but works for smoke tests).
    function writeResultFrame(values, funcResultTags) {
        const frameSize = 4 + values.length * 24;
        let dst;
        if (memoryBox.alloc) {
            dst = memoryBox.alloc(frameSize, 8);
        } else {
            throw new Error("wasmcm-host-shim: wasmcm_alloc not attached");
        }
        const dv = view();
        dv.setUint32(dst, values.length, true);
        for (let i = 0; i < values.length; i++) {
            const tag = funcResultTags[i];
            const [t, lo, hi] = encodeValueTagLoHi(tag, values[i]);
            const entry = dst + 4 + i * 24;
            dv.setUint32(entry, t, true);
            dv.setUint32(entry + 4, 0, true);
            dv.setBigUint64(entry + 8, lo, true);
            dv.setBigUint64(entry + 16, hi, true);
        }
        return [dst, frameSize];
    }

    // Serialized func-type layout:
    //   u32 params_len | u32 results_len | [u8 param_types...] | [u8 result_types...]
    function writeFuncType(outPtr, outCap, paramTags, resultTags) {
        const need = 8 + paramTags.length + resultTags.length;
        if (need > outCap) return 0;
        const dv = view();
        const b = bytes();
        dv.setUint32(outPtr, paramTags.length, true);
        dv.setUint32(outPtr + 4, resultTags.length, true);
        for (let i = 0; i < paramTags.length; i++) b[outPtr + 8 + i] = paramTags[i];
        for (let i = 0; i < resultTags.length; i++) {
            b[outPtr + 8 + paramTags.length + i] = resultTags[i];
        }
        return need;
    }

    function funcTypeSize(paramCount, resultCount) {
        return 8 + paramCount + resultCount;
    }

    function funcMeta(handle) {
        const rec = funcs.get(handle);
        if (!rec) return null;
        return rec;
    }

    // -----------------------------------------------------------------
    // Every one of these maps to a WIT primitive in wit/core-engine.wit.
    // -----------------------------------------------------------------
    const impls = {
        host_engine_capabilities() {
            // Bit layout matching engine-capabilities record (11 bools).
            // We claim MVP: multi-value, reference-types, bulk-memory.
            const caps = 0b111n;
            return caps;
        },

        host_compile(bytesPtr, bytesLen, outErrPtr) {
            clearErr(outErrPtr);
            try {
                const wasmBytes = readBytes(bytesPtr, bytesLen);
                const mod = new WebAssembly.Module(wasmBytes);
                return modules.insert({ module: mod, bytes: wasmBytes });
            } catch (e) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_COMPILE, String(e));
                return 0n;
            }
        },

        host_instantiate(moduleHandle, importsFramePtr, importsFrameLen, outErrPtr) {
            clearErr(outErrPtr);
            const rec = modules.get(moduleHandle);
            if (!rec) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID_HANDLE, "module");
                return 0n;
            }
            // MVP: only empty imports supported (matches runtime-guest
            // M11 scope — it explicitly returns Unlinkable if
            // imports.len() > 0).
            if (importsFrameLen !== 0) {
                writeErrSlot(
                    view(),
                    outErrPtr,
                    HOST_ERR_UNLINKABLE,
                    "shim: non-empty imports frame not yet supported",
                );
                return 0n;
            }
            try {
                const inst = new WebAssembly.Instance(rec.module, {});
                return instances.insert(inst);
            } catch (e) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_UNLINKABLE, String(e));
                return 0n;
            }
        },

        host_instance_export_func(instanceHandle, namePtr, nameLen, outErrPtr) {
            clearErr(outErrPtr);
            const inst = instances.get(instanceHandle);
            if (!inst) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID_HANDLE, "instance");
                return 0n;
            }
            const name = readString(namePtr, nameLen);
            const exp = inst.exports[name];
            if (typeof exp !== "function") return 0n;
            // WebAssembly.Instance exports don't carry an ergonomic
            // type descriptor. Store the function + best-effort empty
            // type; host_func_type_of is a stub (returns zeros).
            return funcs.insert({ fn: exp, paramTags: [], resultTags: [] });
        },
        host_instance_export_memory(instanceHandle, namePtr, nameLen, outErrPtr) {
            clearErr(outErrPtr);
            const inst = instances.get(instanceHandle);
            if (!inst) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID_HANDLE, "instance");
                return 0n;
            }
            const name = readString(namePtr, nameLen);
            const exp = inst.exports[name];
            if (!(exp instanceof WebAssembly.Memory)) return 0n;
            return memories.insert(exp);
        },
        host_instance_export_table(instanceHandle, namePtr, nameLen, outErrPtr) {
            clearErr(outErrPtr);
            const inst = instances.get(instanceHandle);
            if (!inst) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID_HANDLE, "instance");
                return 0n;
            }
            const name = readString(namePtr, nameLen);
            const exp = inst.exports[name];
            if (!(exp instanceof WebAssembly.Table)) return 0n;
            return tables.insert(exp);
        },
        host_instance_export_global(instanceHandle, namePtr, nameLen, outErrPtr) {
            clearErr(outErrPtr);
            const inst = instances.get(instanceHandle);
            if (!inst) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID_HANDLE, "instance");
                return 0n;
            }
            const name = readString(namePtr, nameLen);
            const exp = inst.exports[name];
            if (!(exp instanceof WebAssembly.Global)) return 0n;
            return globals.insert(exp);
        },

        host_func_type_size(_funcHandle) {
            // Best-effort: WebAssembly.Function doesn't expose type descriptors
            // on today's JS APIs. Report empty until type-reflection lands.
            return funcTypeSize(0, 0);
        },
        host_func_type_of(_funcHandle, outPtr, outCap) {
            return writeFuncType(outPtr, outCap, [], []);
        },
        host_call(
            funcHandle,
            argsFramePtr,
            argsFrameLen,
            outResultPtrPtr,
            outResultLenPtr,
            outErrPtr,
        ) {
            clearErr(outErrPtr);
            const rec = funcMeta(funcHandle);
            if (!rec) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID_HANDLE, "func");
                return 0;
            }
            let args;
            try {
                args = decodeArgsFrame(argsFramePtr, argsFrameLen);
            } catch (e) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID, String(e));
                return 0;
            }
            let results;
            try {
                const r = rec.fn(...args);
                if (r === undefined) results = [];
                else if (Array.isArray(r)) results = r;
                else results = [r];
            } catch (e) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_TRAP, String(e), HOST_TRAP_OTHER);
                return 0;
            }
            // Best-effort result-tag inference: assume i32 for integers
            // and f64 for numbers with a fractional part. This is fragile
            // but sufficient for MVP fixtures where the guest already
            // knows the expected types and re-lifts using them.
            const resultTags = results.map((v) => {
                if (typeof v === "bigint") return HOST_VT_I64;
                if (typeof v === "number") {
                    if (Number.isInteger(v)) return HOST_VT_I32;
                    return HOST_VT_F64;
                }
                return HOST_VT_I32;
            });
            try {
                const [ptr, len] = writeResultFrame(results, resultTags);
                view().setUint32(outResultPtrPtr, ptr, true);
                view().setUint32(outResultLenPtr, len, true);
            } catch (e) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_IO, String(e));
                return 0;
            }
            return 0;
        },

        // Memory type: u64 min | u64 max | u8 has_max | u8 shared | u8 is64 | 5 pad = 24 bytes
        host_memory_type_of(memoryHandle, outPtr) {
            const mem = memories.get(memoryHandle);
            const dv = view();
            const b = bytes();
            if (!mem) {
                dv.setBigUint64(outPtr, 0n, true);
                dv.setBigUint64(outPtr + 8, 0n, true);
                b[outPtr + 16] = 0;
                b[outPtr + 17] = 0;
                b[outPtr + 18] = 0;
                return;
            }
            const pages = BigInt(mem.buffer.byteLength / 65536);
            dv.setBigUint64(outPtr, pages, true);
            dv.setBigUint64(outPtr + 8, 0n, true);
            b[outPtr + 16] = 0;
            b[outPtr + 17] = 0;
            b[outPtr + 18] = 0;
        },
        host_memory_size_pages(memoryHandle) {
            const mem = memories.get(memoryHandle);
            if (!mem) return 0n;
            return BigInt(mem.buffer.byteLength / 65536);
        },
        host_memory_grow(memoryHandle, deltaPages, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID_HANDLE, "memory");
                return 0xffffffffffffffffn;
            }
            try {
                const before = mem.grow(Number(deltaPages));
                return BigInt(before);
            } catch (e) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_IO, String(e));
                return 0xffffffffffffffffn;
            }
        },
        host_memory_read(memoryHandle, offset, length, destPtr, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID_HANDLE, "memory");
                return 0;
            }
            const src = new Uint8Array(mem.buffer, Number(offset), Number(length));
            writeBytes(Number(destPtr), src);
            return 0;
        },
        host_memory_write(memoryHandle, offset, srcPtr, length, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID_HANDLE, "memory");
                return 0;
            }
            const src = bytes().subarray(srcPtr, srcPtr + Number(length));
            new Uint8Array(mem.buffer, Number(offset), Number(length)).set(src);
            return 0;
        },
        host_memory_read_u8(memoryHandle, offset, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            return new DataView(mem.buffer).getUint8(Number(offset));
        },
        host_memory_read_u16(memoryHandle, offset, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            return new DataView(mem.buffer).getUint16(Number(offset), true);
        },
        host_memory_read_u32(memoryHandle, offset, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            return new DataView(mem.buffer).getUint32(Number(offset), true);
        },
        host_memory_read_u64(memoryHandle, offset, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0n;
            return new DataView(mem.buffer).getBigUint64(Number(offset), true);
        },
        host_memory_read_f32(memoryHandle, offset, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            return new DataView(mem.buffer).getFloat32(Number(offset), true);
        },
        host_memory_read_f64(memoryHandle, offset, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            return new DataView(mem.buffer).getFloat64(Number(offset), true);
        },
        host_memory_write_u8(memoryHandle, offset, v, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            new DataView(mem.buffer).setUint8(Number(offset), v & 0xff);
            return 0;
        },
        host_memory_write_u16(memoryHandle, offset, v, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            new DataView(mem.buffer).setUint16(Number(offset), v & 0xffff, true);
            return 0;
        },
        host_memory_write_u32(memoryHandle, offset, v, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            new DataView(mem.buffer).setUint32(Number(offset), v >>> 0, true);
            return 0;
        },
        host_memory_write_u64(memoryHandle, offset, v, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            new DataView(mem.buffer).setBigUint64(Number(offset), v, true);
            return 0;
        },
        host_memory_write_f32(memoryHandle, offset, v, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            new DataView(mem.buffer).setFloat32(Number(offset), v, true);
            return 0;
        },
        host_memory_write_f64(memoryHandle, offset, v, outErrPtr) {
            clearErr(outErrPtr);
            const mem = memories.get(memoryHandle);
            if (!mem) return 0;
            new DataView(mem.buffer).setFloat64(Number(offset), v, true);
            return 0;
        },

        // Tables. Minimal support — enough not to panic if the guest
        // pokes them, but a real component using funcref tables would
        // exercise this and expose bugs.
        host_table_type_of(_tableHandle, outPtr) {
            const dv = view();
            const b = bytes();
            b[outPtr] = HOST_VT_FUNCREF;
            dv.setUint32(outPtr + 1, 0, true);
            dv.setUint32(outPtr + 5, 0, true);
            b[outPtr + 9] = 0;
        },
        host_table_size(tableHandle) {
            const t = tables.get(tableHandle);
            return t ? t.length : 0;
        },
        host_table_grow(_tableHandle, _delta, _tag, _lo, _hi, outErrPtr) {
            writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID, "table.grow not implemented");
            return 0xffffffff;
        },
        host_table_get(_tableHandle, _index, _outValPtr, outErrPtr) {
            writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID, "table.get not implemented");
            return 0;
        },
        host_table_set(_tableHandle, _index, _tag, _lo, _hi, outErrPtr) {
            writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID, "table.set not implemented");
            return 0;
        },

        // Globals. Also minimal — canon opts don't currently touch them.
        host_global_type_of(_globalHandle) {
            // Wire: (mutable << 8) | tag. Return zero i32-const stub.
            return 0n;
        },
        host_global_get(globalHandle, outValPtr) {
            const g = globals.get(globalHandle);
            const dv = view();
            dv.setUint32(outValPtr, HOST_VT_I32, true);
            dv.setUint32(outValPtr + 4, 0, true);
            if (g) {
                const val = g.value;
                if (typeof val === "number") dv.setBigUint64(outValPtr + 8, BigInt(val | 0), true);
                else dv.setBigUint64(outValPtr + 8, 0n, true);
            } else {
                dv.setBigUint64(outValPtr + 8, 0n, true);
            }
            dv.setBigUint64(outValPtr + 16, 0n, true);
        },
        host_global_set(globalHandle, _tag, lo, _hi, outErrPtr) {
            clearErr(outErrPtr);
            const g = globals.get(globalHandle);
            if (!g) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID_HANDLE, "global");
                return 0;
            }
            try {
                g.value = Number(lo);
            } catch (e) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID, String(e));
            }
            return 0;
        },

        // Resource release.
        host_release_module(h, _outErrPtr) {
            modules.remove(h);
            return 0;
        },
        host_release_instance(h, _outErrPtr) {
            instances.remove(h);
            return 0;
        },
        host_release_func(h, _outErrPtr) {
            funcs.remove(h);
            return 0;
        },
        host_release_memory(h, _outErrPtr) {
            memories.remove(h);
            return 0;
        },
        host_release_table(h, _outErrPtr) {
            tables.remove(h);
            return 0;
        },
        host_release_global(h, _outErrPtr) {
            globals.remove(h);
            return 0;
        },

        // Module introspection. Enough to satisfy the runtime-guest's
        // linking code that walks imports/exports before instantiate.
        host_module_imports_count(moduleHandle) {
            const rec = modules.get(moduleHandle);
            if (!rec) return 0;
            return WebAssembly.Module.imports(rec.module).length;
        },
        host_module_exports_count(moduleHandle) {
            const rec = modules.get(moduleHandle);
            if (!rec) return 0;
            return WebAssembly.Module.exports(rec.module).length;
        },
        host_module_import_at(moduleHandle, index, outPtr, outCap) {
            const rec = modules.get(moduleHandle);
            if (!rec) return 0;
            const imports = WebAssembly.Module.imports(rec.module);
            if (index >= imports.length) return 0;
            const imp = imports[index];
            // Serialised layout for import: u32 mod_len | u32 name_len |
            // u32 kind_tag | u32 payload_len | mod_bytes | name_bytes | payload
            // Kind tags: 0=func, 1=memory, 2=table, 3=global.
            // Payload for func is empty (type reflection not available in JS).
            const modBytes = new TextEncoder().encode(imp.module);
            const nameBytes = new TextEncoder().encode(imp.name);
            const kindTag = imp.kind === "function"
                ? 0
                : imp.kind === "memory"
                ? 1
                : imp.kind === "table"
                ? 2
                : 3;
            const need = 16 + modBytes.length + nameBytes.length;
            if (need > outCap) return 0;
            const dv = view();
            dv.setUint32(outPtr, modBytes.length, true);
            dv.setUint32(outPtr + 4, nameBytes.length, true);
            dv.setUint32(outPtr + 8, kindTag, true);
            dv.setUint32(outPtr + 12, 0, true);
            const b = bytes();
            b.set(modBytes, outPtr + 16);
            b.set(nameBytes, outPtr + 16 + modBytes.length);
            return need;
        },
        host_module_export_at(moduleHandle, index, outPtr, outCap) {
            const rec = modules.get(moduleHandle);
            if (!rec) return 0;
            const exports = WebAssembly.Module.exports(rec.module);
            if (index >= exports.length) return 0;
            const exp = exports[index];
            // Layout: u32 name_len | u32 kind_tag | u32 payload_len | name_bytes
            const nameBytes = new TextEncoder().encode(exp.name);
            const kindTag = exp.kind === "function"
                ? 0
                : exp.kind === "memory"
                ? 1
                : exp.kind === "table"
                ? 2
                : 3;
            const need = 12 + nameBytes.length;
            if (need > outCap) return 0;
            const dv = view();
            dv.setUint32(outPtr, nameBytes.length, true);
            dv.setUint32(outPtr + 4, kindTag, true);
            dv.setUint32(outPtr + 8, 0, true);
            bytes().set(nameBytes, outPtr + 12);
            return need;
        },

        // Callback-dispatch stubs — mirrors hosts/rust's stub set. MVP
        // runtime-guest never issues these for parse+instantiate+call
        // flows on components without guest-supplied host functions.
        // When guest-dispatch protocol wiring lands, replace with real
        // callback plumbing.
        host_create_host_func(_callbackId, _tyPtr, _tyLen, outErrPtr) {
            if (outErrPtr !== 0) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_UNSUPPORTED, "host_create_host_func");
            }
            return 0n;
        },
        // Wall-27b two-tier dispatch stub. This raw-JS lane doesn't do
        // JSPI; the suspending mint is equivalent to the sync one.
        host_create_host_func_suspending(_callbackId, _tyPtr, _tyLen, outErrPtr) {
            if (outErrPtr !== 0) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_UNSUPPORTED, "host_create_host_func_suspending");
            }
            return 0n;
        },
        host_instantiate_with_imports(_moduleHandle, _importsFramePtr, _importsFrameLen, outErrPtr) {
            if (outErrPtr !== 0) {
                writeErrSlot(view(), outErrPtr, HOST_ERR_UNSUPPORTED, "host_instantiate_with_imports");
            }
            return 0n;
        },
        // ADR-006 Wall 2: host-provider callback dispatch. Real when a
        // provider registry is installed via createPrimitives options;
        // returns UNSUPPORTED otherwise.
        //
        // Wire: (u32 provider_handle, u32 func_idx, u32 args_frame_ptr,
        //        u32 args_frame_len, u32 out_results_ptr, u32 out_results_len_ptr,
        //        u32 out_err_ptr) -> u32
        //
        // Result payload is guest-allocated via wasmcm_alloc so the guest
        // owns the buffer lifecycle. args_frame is a raw byte slice
        // (bytes-in-bytes-out per HostProvider dispatch contract).
        wasmcm_host_call(
            providerHandle,
            funcIdx,
            argsFramePtr,
            argsFrameLen,
            outResultsPtr,
            outResultsLenPtr,
            outErrPtr,
        ) {
            if (!providerRegistry) {
                if (outErrPtr !== 0) {
                    writeErrSlot(view(), outErrPtr, HOST_ERR_UNSUPPORTED, "wasmcm_host_call: no provider registry");
                }
                return HOST_ERR_UNSUPPORTED;
            }
            const argsBytes = readBytes(argsFramePtr, argsFrameLen);
            const result = providerRegistry.dispatch(providerHandle, funcIdx, argsBytes);
            if (result.err) {
                if (outErrPtr !== 0) {
                    writeErrSlot(view(), outErrPtr, HOST_ERR_INVALID, result.err);
                }
                return HOST_ERR_INVALID;
            }
            const ok = result.ok;
            if (!(memoryBox.alloc)) {
                if (outErrPtr !== 0) {
                    writeErrSlot(view(), outErrPtr, HOST_ERR_UNSUPPORTED, "wasmcm_host_call: guest wasmcm_alloc unavailable");
                }
                return HOST_ERR_UNSUPPORTED;
            }
            let bufPtr = 0;
            if (ok.length > 0) {
                bufPtr = memoryBox.alloc(ok.length, 1) >>> 0;
                writeBytes(bufPtr, ok);
            }
            const dv = view();
            dv.setUint32(outResultsPtr, bufPtr, true);
            dv.setUint32(outResultsLenPtr, ok.length, true);
            clearErr(outErrPtr);
            return HOST_OK;
        },
    };

    return {
        impls,
        tables: { modules, instances, funcs, memories, tables, globals },
    };
}

export const KNOWN_HOST_IMPORTS = new Set([
    "host_engine_capabilities",
    "host_compile",
    "host_instantiate",
    "host_instance_export_func",
    "host_instance_export_memory",
    "host_instance_export_table",
    "host_instance_export_global",
    "host_func_type_of",
    "host_func_type_size",
    "host_call",
    "host_memory_type_of",
    "host_memory_size_pages",
    "host_memory_grow",
    "host_memory_read",
    "host_memory_write",
    "host_memory_read_u8",
    "host_memory_read_u16",
    "host_memory_read_u32",
    "host_memory_read_u64",
    "host_memory_read_f32",
    "host_memory_read_f64",
    "host_memory_write_u8",
    "host_memory_write_u16",
    "host_memory_write_u32",
    "host_memory_write_u64",
    "host_memory_write_f32",
    "host_memory_write_f64",
    "host_table_type_of",
    "host_table_size",
    "host_table_grow",
    "host_table_get",
    "host_table_set",
    "host_global_type_of",
    "host_global_get",
    "host_global_set",
    "host_release_module",
    "host_release_instance",
    "host_release_func",
    "host_release_memory",
    "host_release_table",
    "host_release_global",
    "host_module_imports_count",
    "host_module_exports_count",
    "host_module_import_at",
    "host_module_export_at",
    "host_create_host_func",
    "host_create_host_func_suspending",
    "host_instantiate_with_imports",
    "wasmcm_host_call",
]);
