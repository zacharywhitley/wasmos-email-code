// Pure-JS Component Model binary decoder.
//
// Walks a `component.wasm` blob (magic 0x00 0x61 0x73 0x6d, version
// 0x0d 0x00, layer 0x01 0x00) and returns a stable, wit-js-bindgen-
// friendly IR:
//
//   {
//     kind: "component",
//     preamble: { version, layer },
//     coreModules: Uint8Array[],   // raw core-wasm blobs, wire order
//     imports:  ExternRef[],       // top-level component imports
//     exports:  ExternRef[],       // top-level component exports
//     canon:    CanonEntry[],      // recognized canonical ops (v0.1 core)
//     sections: SectionRef[],      // full section directory
//     nested:   DecodedComponent[],// section-4 nested components, recursively
//     features: Set<string>,       // deferred features encountered
//   }
//
// The decoder is DECODE-only. It does not lift/lower canonical ABI
// values, does not link, does not execute. Wit-js-bindgen (or any
// other lift/lower engine) consumes the returned structure plus the
// core module(s) to drive `WebAssembly.compile` + `WebAssembly.instantiate`.
//
// Wire format reference: `docs/milestones/m1-artifacts/research-cm-binary.md`.

const CM_PREAMBLE = new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00]);

// Section discriminants (Binary.md → Component Definitions). Kept
// here so error messages can name a section without asking the
// caller. Duplicates crates/wasmcm-parser/src/decoder.rs mod section_id.
export const SECTION = Object.freeze({
    CUSTOM: 0,
    CORE_MODULE: 1,
    CORE_INSTANCE: 2,
    CORE_TYPE: 3,
    COMPONENT: 4,
    COMPONENT_INSTANCE: 5,
    ALIAS: 6,
    COMPONENT_TYPE: 7,
    CANON: 8,
    START: 9,
    IMPORT: 10,
    EXPORT: 11,
    VALUE: 12,
});

export class DecoderError extends Error {
    constructor(message, offset) {
        super(offset === undefined ? message : `${message} @ 0x${offset.toString(16)}`);
        this.name = "DecoderError";
        this.offset = offset;
    }
}

/**
 * Decode a Component Model binary blob into a portable IR.
 *
 * @param {Uint8Array|ArrayBuffer} bytes - raw component wasm.
 * @returns {DecodedComponent}
 * @throws {DecoderError} on bad preamble or truncated section.
 */
export function decodeComponent(bytes) {
    const buf = normalizeBytes(bytes);
    return decodeComponentInner(buf, 0, buf.length);
}

/**
 * Compile core module N (default 0) from a decoded component to a
 * `WebAssembly.Module`. Async; delegates to `WebAssembly.compile`.
 *
 * @param {DecodedComponent} decoded
 * @param {number} [index=0]
 * @returns {Promise<WebAssembly.Module>}
 */
export function compileCoreModule(decoded, index = 0) {
    if (!decoded || decoded.kind !== "component") {
        throw new TypeError("decoded: expected DecodedComponent");
    }
    const mods = decoded.coreModules;
    if (!mods || index >= mods.length) {
        throw new RangeError(`core module index ${index} out of range (have ${mods?.length ?? 0})`);
    }
    return WebAssembly.compile(mods[index]);
}

/** Compile every top-level core module in wire order. */
export function compileAllCoreModules(decoded) {
    if (!decoded || decoded.kind !== "component") {
        throw new TypeError("decoded: expected DecodedComponent");
    }
    return Promise.all(decoded.coreModules.map((b) => WebAssembly.compile(b)));
}

// -------------------------------------------------------------------
// Internal — recursive component decoder.
// -------------------------------------------------------------------

function decodeComponentInner(buf, start, end) {
    if (end - start < 8) {
        throw new DecoderError("component too short for preamble", start);
    }
    for (let i = 0; i < 8; i++) {
        if (buf[start + i] !== CM_PREAMBLE[i]) {
            throw new DecoderError(
                `bad component preamble at byte ${i} (got 0x${buf[start + i].toString(16)}, want 0x${CM_PREAMBLE[i].toString(16)})`,
                start + i,
            );
        }
    }

    const out = {
        kind: "component",
        preamble: {
            version: [buf[start + 4], buf[start + 5]],
            layer: [buf[start + 6], buf[start + 7]],
        },
        coreModules: [],
        imports: [],
        exports: [],
        canon: [],
        sections: [],
        nested: [],
        features: new Set(),
    };

    const r = new Reader(buf, start + 8, end);
    while (r.pos < r.end) {
        const sectionStart = r.pos;
        const id = r.readByte();
        const len = r.readUleb32();
        const payloadStart = r.pos;
        const payloadEnd = payloadStart + len;
        if (payloadEnd > r.end) {
            throw new DecoderError(
                `section id=${id} payload runs past component end (len=${len}, remaining=${r.end - payloadStart})`,
                sectionStart,
            );
        }
        out.sections.push({
            id,
            offset: sectionStart,
            headerLen: payloadStart - sectionStart,
            payloadOffset: payloadStart,
            payloadLength: len,
        });

        switch (id) {
            case SECTION.CORE_MODULE: {
                // Payload IS the raw core module (preamble + sections).
                // Copy so callers can retain past the original buffer's lifetime.
                out.coreModules.push(buf.slice(payloadStart, payloadEnd));
                break;
            }
            case SECTION.COMPONENT: {
                // Nested component, recurse. Payload starts with the
                // 8-byte CM preamble again.
                const nested = decodeComponentInner(buf, payloadStart, payloadEnd);
                out.nested.push(nested);
                break;
            }
            case SECTION.IMPORT: {
                const sub = new Reader(buf, payloadStart, payloadEnd);
                const n = sub.readUleb32();
                for (let i = 0; i < n; i++) {
                    out.imports.push(decodeImport(sub, out.features));
                }
                assertConsumed(sub, "import section");
                break;
            }
            case SECTION.EXPORT: {
                const sub = new Reader(buf, payloadStart, payloadEnd);
                const n = sub.readUleb32();
                for (let i = 0; i < n; i++) {
                    out.exports.push(decodeExport(sub, out.features));
                }
                assertConsumed(sub, "export section");
                break;
            }
            case SECTION.CANON: {
                const sub = new Reader(buf, payloadStart, payloadEnd);
                const n = sub.readUleb32();
                for (let i = 0; i < n; i++) {
                    out.canon.push(decodeCanon(sub, out.features));
                }
                // Every discriminant in the current CM spec is decoded
                // in `decodeCanon`; any unknown byte throws. Assert full
                // consumption so a truly opaque tail is not silently
                // ignored — matches the import/export sections.
                assertConsumed(sub, "canon section");
                break;
            }
            case SECTION.START:
                out.features.add("start");
                break;
            case SECTION.VALUE:
                out.features.add("values");
                break;
            case SECTION.CUSTOM:
                // Preserve name-and-payload span in sections directory only.
                break;
            default:
                // Types, aliases, core/component instances, core-types.
                // Kept opaque for v0.1 — full IR reconstruction lives in
                // the Rust parser (crates/wasmcm-parser). Consumers that
                // need it should either drive the Rust parser through
                // wasmcm-cm-host + runtime-guest, or extend this decoder.
                break;
        }
        r.pos = payloadEnd;
    }
    return out;
}

// -------------------------------------------------------------------
// Import / export decoding.
// -------------------------------------------------------------------

function decodeImport(r, features) {
    const name = decodeExternName(r);
    const ty = decodeExternType(r, features);
    return {
        kind: "import",
        name,
        externType: ty,
        // Convenience: single string keyed the way wit-js-bindgen expects.
        // The interface prefix (namespace:package/interface[@ver]) lives
        // in `name.name`; wit-js-bindgen matches by that string.
        key: name.name,
    };
}

function decodeExport(r, features) {
    const name = decodeExternName(r);
    const sort = decodeSort(r);
    const idx = r.readUleb32();
    // Optional ascribed externtype (`<T>?`: 0x00 absent / 0x01 present).
    const hasAscribed = r.readByte();
    let ascribed = null;
    if (hasAscribed === 0x01) {
        ascribed = decodeExternType(r, features);
    } else if (hasAscribed !== 0x00) {
        throw new DecoderError(
            `export: bad optional-ascription tag 0x${hasAscribed.toString(16)}`,
            r.pos - 1,
        );
    }
    return {
        kind: "export",
        name,
        sort,
        index: idx,
        ascribed,
        key: name.name,
    };
}

function decodeExternName(r) {
    // nameattributes = form-byte name [attributes-vec if 0x02].
    const form = r.readByte();
    if (form !== 0x00 && form !== 0x01 && form !== 0x02) {
        throw new DecoderError(
            `nameattributes: unknown form byte 0x${form.toString(16)}`,
            r.pos - 1,
        );
    }
    const name = r.readName();
    const attrs = { form };
    if (form === 0x02) {
        const n = r.readUleb32();
        for (let i = 0; i < n; i++) {
            const tag = r.readByte();
            switch (tag) {
                case 0x00:
                    attrs.implements = r.readName();
                    break;
                case 0x01:
                    attrs.versionSuffix = r.readName();
                    break;
                case 0x02:
                    attrs.externalId = r.readName();
                    break;
                default:
                    throw new DecoderError(
                        `attribute: unknown tag 0x${tag.toString(16)}`,
                        r.pos - 1,
                    );
            }
        }
    }
    return { name, attrs };
}

function decodeExternType(r, features) {
    const disc = r.readByte();
    switch (disc) {
        case 0x00: {
            // 0x00 0x11 core:typeidx → core module type.
            const sub = r.readByte();
            if (sub !== 0x11) {
                throw new DecoderError(
                    `externtype 0x00 expects 0x11 sub, got 0x${sub.toString(16)}`,
                    r.pos - 1,
                );
            }
            return { kind: "core-module", coreTypeIdx: r.readUleb32() };
        }
        case 0x01:
            return { kind: "func", typeIdx: r.readUleb32() };
        case 0x02: {
            features.add("values");
            const bnd = r.readByte();
            if (bnd === 0x00) return { kind: "value-eq", valueIdx: r.readUleb32() };
            if (bnd === 0x01) return { kind: "value-type", valType: decodeValtype(r, features) };
            throw new DecoderError(
                `valuebound: bad tag 0x${bnd.toString(16)}`,
                r.pos - 1,
            );
        }
        case 0x03: {
            const bnd = r.readByte();
            if (bnd === 0x00) return { kind: "type-eq", typeIdx: r.readUleb32() };
            if (bnd === 0x01) return { kind: "type-sub-resource" };
            throw new DecoderError(
                `typebound: bad tag 0x${bnd.toString(16)}`,
                r.pos - 1,
            );
        }
        case 0x04:
            return { kind: "component", typeIdx: r.readUleb32() };
        case 0x05:
            return { kind: "instance", typeIdx: r.readUleb32() };
        default:
            throw new DecoderError(
                `externtype: unknown discriminant 0x${disc.toString(16)}`,
                r.pos - 1,
            );
    }
}

// valtype = SLEB negative (primvaltype) OR non-negative (typeidx).
function decodeValtype(r, features) {
    const before = r.pos;
    const v = r.readSleb33();
    if (v >= 0) return { kind: "typeidx", typeIdx: v };
    // Negative → primvaltype byte at `before`.
    const tag = r.buf[before];
    const prim = PRIMITIVES[tag];
    if (!prim) {
        throw new DecoderError(
            `valtype: unknown primvaltype tag 0x${tag.toString(16)}`,
            before,
        );
    }
    if (prim === "error-context") features.add("error-context");
    return { kind: "prim", prim };
}

const PRIMITIVES = {
    0x7f: "bool",
    0x7e: "s8",
    0x7d: "u8",
    0x7c: "s16",
    0x7b: "u16",
    0x7a: "s32",
    0x79: "u32",
    0x78: "s64",
    0x77: "u64",
    0x76: "f32",
    0x75: "f64",
    0x74: "char",
    0x73: "string",
    0x64: "error-context",
};

// sort byte(s): 0x00 core:sort (nested byte), 0x01 func, 0x02 value,
// 0x03 type, 0x04 component, 0x05 instance.
function decodeSort(r) {
    const b = r.readByte();
    switch (b) {
        case 0x00: {
            const sub = r.readByte();
            switch (sub) {
                case 0x00: return "core-func";
                case 0x01: return "core-table";
                case 0x02: return "core-memory";
                case 0x03: return "core-global";
                case 0x04: return "core-tag";
                case 0x10: return "core-type";
                case 0x11: return "core-module";
                case 0x12: return "core-instance";
                default:
                    throw new DecoderError(
                        `sort: unknown core sub-tag 0x${sub.toString(16)}`,
                        r.pos - 1,
                    );
            }
        }
        case 0x01: return "func";
        case 0x02: return "value";
        case 0x03: return "type";
        case 0x04: return "component";
        case 0x05: return "instance";
        default:
            throw new DecoderError(`sort: unknown tag 0x${b.toString(16)}`, r.pos - 1);
    }
}

// -------------------------------------------------------------------
// Canon section.
//
// Covers the full canonical-definitions grammar from
// design/mvp/Binary.md → *Canonical Definitions*:
//   * lift / lower / resource.{new,drop,rep} — sync core (🪙 base).
//   * task.{cancel,return} / subtask.{cancel,drop} / context.{get,set} /
//     backpressure.{set,inc,dec} — async 🔀.
//   * stream.{new,read,write,cancel-read,cancel-write,drop-readable,
//     drop-writable} — streams 🔀.
//   * future.{new,read,write,cancel-read,cancel-write,drop-readable,
//     drop-writable} — futures 🔀.
//   * error-context.{new,debug-message,drop} — 📝.
//   * waitable-set.{new,wait,poll,drop} / waitable.join — 🔀.
//   * thread.{index,new-indirect,resume-later,suspend,yield,
//     suspend-then-resume,yield-then-resume,suspend-then-promote,
//     yield-then-promote,spawn-ref,spawn-indirect,available-parallelism}
//     — 🧵 and 🧵②.
//
// Unknown discriminants throw `DecoderError`; the outer section reader
// then treats the canon section as truncated. The "canon-tail-opaque"
// feature flag from the v0.1 stub has been retired now that every
// discriminant in the current spec is decoded.
// -------------------------------------------------------------------

function decodeCanon(r, features) {
    const disc = r.readByte();
    switch (disc) {
        // -- Sync core -------------------------------------------------
        case 0x00: {
            // lift: 0x00 core:funcidx opts typeidx (with a second 0x00 sort byte).
            const sortByte = r.readByte();
            if (sortByte !== 0x00) {
                throw new DecoderError(
                    `canon lift: expected inner 0x00 sort, got 0x${sortByte.toString(16)}`,
                    r.pos - 1,
                );
            }
            const coreFuncIdx = r.readUleb32();
            const opts = decodeCanonOpts(r, features);
            const typeIdx = r.readUleb32();
            return { kind: "lift", coreFuncIdx, opts, typeIdx };
        }
        case 0x01: {
            const sortByte = r.readByte();
            if (sortByte !== 0x00) {
                throw new DecoderError(
                    `canon lower: expected inner 0x00 sort, got 0x${sortByte.toString(16)}`,
                    r.pos - 1,
                );
            }
            const funcIdx = r.readUleb32();
            const opts = decodeCanonOpts(r, features);
            return { kind: "lower", funcIdx, opts };
        }
        case 0x02:
            return { kind: "resource.new", typeIdx: r.readUleb32() };
        case 0x03:
            return { kind: "resource.drop", typeIdx: r.readUleb32() };
        case 0x04:
            return { kind: "resource.rep", typeIdx: r.readUleb32() };

        // -- Async: task / subtask / context / backpressure ------------
        case 0x05:
            features.add("async");
            return { kind: "task.cancel" };
        case 0x06:
            features.add("async");
            return { kind: "subtask.cancel", async: decodeAsyncFlag(r) };
        case 0x08:
            // backpressure.set was removed from the spec (🔀✕) but must
            // still be recognized for backward compatibility with old
            // producers.
            features.add("async");
            features.add("backpressure-set-removed");
            return { kind: "backpressure.set" };
        case 0x09: {
            features.add("async");
            const result = decodeResultList(r, features);
            const opts = decodeCanonOpts(r, features);
            return { kind: "task.return", result, opts };
        }
        case 0x0a: {
            features.add("async");
            const valType = decodeValtype(r, features);
            const slot = r.readUleb32();
            return { kind: "context.get", valType, slot };
        }
        case 0x0b: {
            features.add("async");
            const valType = decodeValtype(r, features);
            const slot = r.readUleb32();
            return { kind: "context.set", valType, slot };
        }
        case 0x0c:
            // thread.yield is 🔀 (not 🧵) per Binary.md.
            features.add("async");
            return { kind: "thread.yield", cancel: decodeCancelFlag(r) };
        case 0x0d:
            features.add("async");
            return { kind: "subtask.drop" };

        // -- Streams (🔀) ---------------------------------------------
        case 0x0e:
            features.add("async"); features.add("streams");
            return { kind: "stream.new", typeIdx: r.readUleb32() };
        case 0x0f: {
            features.add("async"); features.add("streams");
            const typeIdx = r.readUleb32();
            const opts = decodeCanonOpts(r, features);
            return { kind: "stream.read", typeIdx, opts };
        }
        case 0x10: {
            features.add("async"); features.add("streams");
            const typeIdx = r.readUleb32();
            const opts = decodeCanonOpts(r, features);
            return { kind: "stream.write", typeIdx, opts };
        }
        case 0x11: {
            features.add("async"); features.add("streams");
            const typeIdx = r.readUleb32();
            return { kind: "stream.cancel-read", typeIdx, async: decodeAsyncFlag(r) };
        }
        case 0x12: {
            features.add("async"); features.add("streams");
            const typeIdx = r.readUleb32();
            return { kind: "stream.cancel-write", typeIdx, async: decodeAsyncFlag(r) };
        }
        case 0x13:
            features.add("async"); features.add("streams");
            return { kind: "stream.drop-readable", typeIdx: r.readUleb32() };
        case 0x14:
            features.add("async"); features.add("streams");
            return { kind: "stream.drop-writable", typeIdx: r.readUleb32() };

        // -- Futures (🔀) ---------------------------------------------
        case 0x15:
            features.add("async"); features.add("futures");
            return { kind: "future.new", typeIdx: r.readUleb32() };
        case 0x16: {
            features.add("async"); features.add("futures");
            const typeIdx = r.readUleb32();
            const opts = decodeCanonOpts(r, features);
            return { kind: "future.read", typeIdx, opts };
        }
        case 0x17: {
            features.add("async"); features.add("futures");
            const typeIdx = r.readUleb32();
            const opts = decodeCanonOpts(r, features);
            return { kind: "future.write", typeIdx, opts };
        }
        case 0x18: {
            features.add("async"); features.add("futures");
            const typeIdx = r.readUleb32();
            return { kind: "future.cancel-read", typeIdx, async: decodeAsyncFlag(r) };
        }
        case 0x19: {
            features.add("async"); features.add("futures");
            const typeIdx = r.readUleb32();
            return { kind: "future.cancel-write", typeIdx, async: decodeAsyncFlag(r) };
        }
        case 0x1a:
            features.add("async"); features.add("futures");
            return { kind: "future.drop-readable", typeIdx: r.readUleb32() };
        case 0x1b:
            features.add("async"); features.add("futures");
            return { kind: "future.drop-writable", typeIdx: r.readUleb32() };

        // -- Error-context (📝) ---------------------------------------
        case 0x1c: {
            features.add("error-context");
            const opts = decodeCanonOpts(r, features);
            return { kind: "error-context.new", opts };
        }
        case 0x1d: {
            features.add("error-context");
            const opts = decodeCanonOpts(r, features);
            return { kind: "error-context.debug-message", opts };
        }
        case 0x1e:
            features.add("error-context");
            return { kind: "error-context.drop" };

        // -- Waitables (🔀) -------------------------------------------
        case 0x1f:
            features.add("async"); features.add("waitables");
            return { kind: "waitable-set.new" };
        case 0x20: {
            features.add("async"); features.add("waitables");
            const cancel = decodeCancelFlag(r);
            const coreMemIdx = r.readUleb32();
            return { kind: "waitable-set.wait", cancel, coreMemIdx };
        }
        case 0x21: {
            features.add("async"); features.add("waitables");
            const cancel = decodeCancelFlag(r);
            const coreMemIdx = r.readUleb32();
            return { kind: "waitable-set.poll", cancel, coreMemIdx };
        }
        case 0x22:
            features.add("async"); features.add("waitables");
            return { kind: "waitable-set.drop" };
        case 0x23:
            features.add("async"); features.add("waitables");
            return { kind: "waitable.join" };

        // -- Backpressure inc/dec (🔀) --------------------------------
        case 0x24:
            features.add("async");
            return { kind: "backpressure.inc" };
        case 0x25:
            features.add("async");
            return { kind: "backpressure.dec" };

        // -- Threads (🧵) ---------------------------------------------
        case 0x26:
            features.add("threads");
            return { kind: "thread.index" };
        case 0x27: {
            features.add("threads");
            const coreTypeIdx = r.readUleb32();
            const coreTableIdx = r.readUleb32();
            return { kind: "thread.new-indirect", coreTypeIdx, coreTableIdx };
        }
        case 0x28:
            features.add("threads");
            return { kind: "thread.resume-later" };
        case 0x29:
            features.add("threads");
            return { kind: "thread.suspend", cancel: decodeCancelFlag(r) };
        case 0x2a:
            features.add("threads");
            return { kind: "thread.suspend-then-resume", cancel: decodeCancelFlag(r) };
        case 0x2b:
            features.add("threads");
            return { kind: "thread.yield-then-resume", cancel: decodeCancelFlag(r) };
        case 0x2c:
            features.add("threads");
            return { kind: "thread.suspend-then-promote", cancel: decodeCancelFlag(r) };
        case 0x2d:
            features.add("threads");
            return { kind: "thread.yield-then-promote", cancel: decodeCancelFlag(r) };

        // -- Shared-everything threads (🧵②) --------------------------
        case 0x40: {
            features.add("threads"); features.add("threads-shared");
            const shared = decodeSharedFlag(r);
            const coreTypeIdx = r.readUleb32();
            return { kind: "thread.spawn-ref", shared, coreTypeIdx };
        }
        case 0x41: {
            features.add("threads"); features.add("threads-shared");
            const shared = decodeSharedFlag(r);
            const coreTypeIdx = r.readUleb32();
            const coreTableIdx = r.readUleb32();
            return { kind: "thread.spawn-indirect", shared, coreTypeIdx, coreTableIdx };
        }
        case 0x42:
            features.add("threads"); features.add("threads-shared");
            return { kind: "thread.available-parallelism", shared: decodeSharedFlag(r) };

        default:
            throw new DecoderError(
                `canon: unknown discriminant 0x${disc.toString(16)}`,
                r.pos - 1,
            );
    }
}

// `async?` in Binary.md — 0x00 absent, 0x01 async.
function decodeAsyncFlag(r) {
    const b = r.readByte();
    if (b === 0x00) return false;
    if (b === 0x01) return true;
    throw new DecoderError(
        `canon: bad async? flag 0x${b.toString(16)} (want 0x00 or 0x01)`,
        r.pos - 1,
    );
}

// `cancel?` in Binary.md — 0x00 absent, 0x01 cancellable.
function decodeCancelFlag(r) {
    const b = r.readByte();
    if (b === 0x00) return false;
    if (b === 0x01) return true;
    throw new DecoderError(
        `canon: bad cancel? flag 0x${b.toString(16)} (want 0x00 or 0x01)`,
        r.pos - 1,
    );
}

// `sh?` in Binary.md — 0x00 absent, 0x01 shared 🧵②.
function decodeSharedFlag(r) {
    const b = r.readByte();
    if (b === 0x00) return false;
    if (b === 0x01) return true;
    throw new DecoderError(
        `canon: bad sh? flag 0x${b.toString(16)} (want 0x00 or 0x01)`,
        r.pos - 1,
    );
}

// `resultlist` in Binary.md (§Type Definitions):
//   0x00 valtype        → single-result
//   0x01 0x00           → empty (no result)
// Used by both `functype` and `task.return`.
function decodeResultList(r, features) {
    const tag = r.readByte();
    if (tag === 0x00) {
        return decodeValtype(r, features);
    }
    if (tag === 0x01) {
        const sub = r.readByte();
        if (sub !== 0x00) {
            throw new DecoderError(
                `resultlist: 0x01 must be followed by 0x00, got 0x${sub.toString(16)}`,
                r.pos - 1,
            );
        }
        return null;
    }
    throw new DecoderError(
        `resultlist: bad tag 0x${tag.toString(16)} (want 0x00 or 0x01)`,
        r.pos - 1,
    );
}

function decodeCanonOpts(r, features) {
    const n = r.readUleb32();
    const opts = [];
    for (let i = 0; i < n; i++) {
        const tag = r.readByte();
        switch (tag) {
            case 0x00: opts.push({ kind: "string-encoding", encoding: "utf8" }); break;
            case 0x01: opts.push({ kind: "string-encoding", encoding: "utf16" }); break;
            case 0x02: opts.push({ kind: "string-encoding", encoding: "latin1+utf16" }); break;
            case 0x03: opts.push({ kind: "memory", coreMemIdx: r.readUleb32() }); break;
            case 0x04: opts.push({ kind: "realloc", coreFuncIdx: r.readUleb32() }); break;
            case 0x05: opts.push({ kind: "post-return", coreFuncIdx: r.readUleb32() }); break;
            case 0x06: features.add("async"); opts.push({ kind: "async" }); break;
            case 0x07:
                features.add("async");
                opts.push({ kind: "callback", coreFuncIdx: r.readUleb32() });
                break;
            default:
                throw new DecoderError(
                    `canonopt: unknown tag 0x${tag.toString(16)}`,
                    r.pos - 1,
                );
        }
    }
    return opts;
}

// -------------------------------------------------------------------
// Byte / LEB / name reader.
// -------------------------------------------------------------------

class Reader {
    constructor(buf, start, end) {
        this.buf = buf;
        this.pos = start;
        this.end = end;
    }
    readByte() {
        if (this.pos >= this.end) {
            throw new DecoderError("unexpected end of input (byte)", this.pos);
        }
        return this.buf[this.pos++];
    }
    readBytes(n) {
        if (this.pos + n > this.end) {
            throw new DecoderError(`unexpected end of input (want ${n} bytes)`, this.pos);
        }
        const out = this.buf.subarray(this.pos, this.pos + n);
        this.pos += n;
        return out;
    }
    readUleb32() {
        let result = 0;
        let shift = 0;
        const startPos = this.pos;
        for (;;) {
            const b = this.readByte();
            result |= (b & 0x7f) << shift;
            if ((b & 0x80) === 0) break;
            shift += 7;
            if (shift > 32) {
                throw new DecoderError("ULEB128 too long for u32", startPos);
            }
        }
        return result >>> 0;
    }
    // Read signed LEB128 producing a JS number safely across the
    // i33-range used by valtype (positives are typeidx u32; negatives
    // are single-byte prim discriminants ≥ -64).
    readSleb33() {
        let result = 0;
        let shift = 0;
        let b;
        const startPos = this.pos;
        do {
            b = this.readByte();
            result |= (b & 0x7f) << shift;
            shift += 7;
            if (shift > 35) {
                throw new DecoderError("SLEB128 too long for i33", startPos);
            }
        } while (b & 0x80);
        // Sign-extend if the final byte's sign bit is set.
        if (shift < 32 && (b & 0x40) !== 0) {
            result |= -(1 << shift);
        }
        return result;
    }
    readName() {
        const len = this.readUleb32();
        const bytes = this.readBytes(len);
        try {
            return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
        } catch (_e) {
            throw new DecoderError("invalid UTF-8 in name", this.pos - len);
        }
    }
}

function assertConsumed(r, what) {
    if (r.pos !== r.end) {
        throw new DecoderError(
            `${what}: ${r.end - r.pos} trailing bytes after last entry`,
            r.pos,
        );
    }
}

function normalizeBytes(bytes) {
    if (bytes instanceof Uint8Array) return bytes;
    if (bytes instanceof ArrayBuffer) return new Uint8Array(bytes);
    if (ArrayBuffer.isView(bytes)) {
        return new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    }
    throw new TypeError("bytes: expected Uint8Array or ArrayBuffer");
}

/**
 * @typedef {Object} DecodedComponent
 * @property {"component"} kind
 * @property {{version: [number, number], layer: [number, number]}} preamble
 * @property {Uint8Array[]} coreModules
 * @property {ExternRef[]} imports
 * @property {ExternRef[]} exports
 * @property {CanonEntry[]} canon
 * @property {SectionRef[]} sections
 * @property {DecodedComponent[]} nested
 * @property {Set<string>} features
 */

/**
 * @typedef {Object} ExternRef
 * @property {"import" | "export"} kind
 * @property {{name: string, attrs: object}} name
 * @property {object} [externType]
 * @property {string} [sort]
 * @property {number} [index]
 * @property {object|null} [ascribed]
 * @property {string} key                    - shorthand: name.name
 */

/**
 * @typedef {Object} SectionRef
 * @property {number} id
 * @property {number} offset
 * @property {number} headerLen
 * @property {number} payloadOffset
 * @property {number} payloadLength
 */

/**
 * @typedef {Object} CanonEntry
 * @property {string} kind
 */
