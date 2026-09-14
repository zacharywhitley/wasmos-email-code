// Dispatcher-frame v1 codec (byte-parity port of hosts/rust-cm/src/guest_dispatch.rs).
//
// Wire layout MUST match the Rust reference byte-for-byte because the
// same adapter-wasm-cm.wasm allocates + writes frames on the guest side.
//
// Value sizes / alignments (spec §Layout):
//
//   | val-type   | bytes | align |
//   |------------|------:|------:|
//   | i32        |     4 |     4 |
//   | i64        |     8 |     8 |
//   | f32        |     4 |     4 |
//   | f64        |     8 |     8 |
//   | v128       |    16 |    16 |
//   | funcref    |     8 |     8 |
//   | externref  |     8 |     8 |
//
// Frame align  = max(value_align) or 1 if empty.
// Frame size   = align_up(last_offset + last_size, frame_align).
//
// Value types are accepted as either a string ("i32") or the WIT-generated
// object shape ({ tag: "i32" }); frame_offsets normalizes internally.
//
// Reference: hosts/rust-cm/src/guest_dispatch.rs.

/** @typedef {"i32"|"i64"|"f32"|"f64"|"v128"|"funcref"|"externref"} CoreValType */
/** @typedef {CoreValType | { tag: CoreValType }} CoreValTypeArg */

const _dv = (buf) =>
    new DataView(buf.buffer, buf.byteOffset, buf.byteLength);

function tagOf(t) {
    return typeof t === "string" ? t : t?.tag;
}

/** Byte size of a single core value per dispatcher-frame v1. */
export function valueBytes(t) {
    switch (tagOf(t)) {
        case "i32":
        case "f32":
            return 4;
        case "i64":
        case "f64":
        case "funcref":
        case "externref":
            return 8;
        case "v128":
            return 16;
        default:
            throw new Error(`dispatcher-frame v1: unknown CoreValType ${JSON.stringify(t)}`);
    }
}

/** Natural alignment == bytes for every v1 core type. */
export function valueAlign(t) {
    return valueBytes(t);
}

function alignUp(x, align) {
    // align is a power of two per the spec.
    return (x + align - 1) & ~(align - 1);
}

/**
 * (offsets[], total_size, frame_align) for a value-type sequence.
 * Empty sequence → ([], 0, 1) — parity with Rust frame_offsets/frame_layout.
 */
export function frameOffsets(types) {
    const offsets = [];
    if (types.length === 0) return { offsets, size: 0, align: 1 };
    let offset = 0;
    let maxAlign = 1;
    for (const t of types) {
        const a = valueAlign(t);
        const b = valueBytes(t);
        if (a > maxAlign) maxAlign = a;
        offset = alignUp(offset, a);
        offsets.push(offset);
        offset += b;
    }
    return { offsets, size: alignUp(offset, maxAlign), align: maxAlign };
}

/** (size, align) for a value-type sequence — Rust frame_layout parity. */
export function frameLayout(types) {
    const { size, align } = frameOffsets(types);
    return { size, align };
}

/**
 * Encode a list of CoreValue-shaped values into a dispatcher-frame v1
 * byte buffer. `vals[i]` is `{ tag, val }` per the lifted CoreValue shape
 * (see generated/wasmcm-host-full.impl.mjs::_lift_CoreValue). `types[i]`
 * is the expected CoreValType — its tag drives layout.
 *
 * MVP semantics (mirrors hosts/rust-cm/src/guest_dispatch.rs encode_frame):
 *   - funcref / externref slots write zeros (null); non-null refs across
 *     the WIT boundary aren't supported yet in the reference impl either.
 *   - v128 val must be a `[BigInt low, BigInt high]` tuple.
 *   - i64 val may be number or BigInt; coerced to BigInt.
 *   - Mismatched tag/type leaves that slot zero — call site will surface
 *     the error when the underlying WebAssembly call rejects the args.
 */
export function encodeFrame(vals, types) {
    if (vals.length !== types.length) {
        throw new Error(`encodeFrame arity mismatch: vals=${vals.length} types=${types.length}`);
    }
    const { offsets, size } = frameOffsets(types);
    const buf = new Uint8Array(size);
    const dv = _dv(buf);
    for (let i = 0; i < types.length; i++) {
        const off = offsets[i];
        const tt = tagOf(types[i]);
        const v = vals[i];
        // Values from lifted CoreValue are { tag, val }; but we honor the
        // frame's declared type (types[i]) as the authoritative layout.
        const raw = v?.val;
        switch (tt) {
            case "i32":
                dv.setInt32(off, (raw | 0) >> 0, true);
                break;
            case "i64":
                dv.setBigInt64(off, typeof raw === "bigint" ? raw : BigInt(raw ?? 0), true);
                break;
            case "f32":
                dv.setFloat32(off, Number(raw ?? 0), true);
                break;
            case "f64":
                dv.setFloat64(off, Number(raw ?? 0), true);
                break;
            case "v128": {
                const lo = raw?.[0] ?? 0n;
                const hi = raw?.[1] ?? 0n;
                dv.setBigUint64(off, typeof lo === "bigint" ? lo : BigInt(lo), true);
                dv.setBigUint64(off + 8, typeof hi === "bigint" ? hi : BigInt(hi), true);
                break;
            }
            case "funcref":
            case "externref":
                // MVP: null-ref only — write 8 zero bytes.
                dv.setBigUint64(off, 0n, true);
                break;
            default:
                throw new Error(`encodeFrame: unhandled type ${tt}`);
        }
    }
    return buf;
}

/**
 * Decode a dispatcher-frame v1 byte buffer into an array of CoreValue
 * objects (`{ tag, val }`) — one per entry in `types`. Reverse of
 * encodeFrame.
 *
 * The Rust reference emits `Val::I64(0)` for funcref/externref slots
 * (null-ref MVP); we emit `{ tag: "funcref", val: undefined }` and
 * `{ tag: "externref", val: undefined }` respectively — the option-none
 * shape the generated CoreValue lower expects.
 */
export function decodeFrame(bytes, types) {
    const buf = bytes instanceof Uint8Array
        ? bytes
        : new Uint8Array(bytes.buffer ?? bytes, bytes.byteOffset ?? 0, bytes.byteLength ?? bytes.length);
    const { offsets, size } = frameOffsets(types);
    if (buf.byteLength < size) {
        throw new Error(`decodeFrame: buffer ${buf.byteLength} < required ${size}`);
    }
    const dv = _dv(buf);
    const out = new Array(types.length);
    for (let i = 0; i < types.length; i++) {
        const off = offsets[i];
        const tt = tagOf(types[i]);
        switch (tt) {
            case "i32":
                out[i] = { tag: "i32", val: dv.getInt32(off, true) };
                break;
            case "i64":
                out[i] = { tag: "i64", val: dv.getBigInt64(off, true) };
                break;
            case "f32":
                out[i] = { tag: "f32", val: dv.getFloat32(off, true) };
                break;
            case "f64":
                out[i] = { tag: "f64", val: dv.getFloat64(off, true) };
                break;
            case "v128": {
                const lo = dv.getBigUint64(off, true);
                const hi = dv.getBigUint64(off + 8, true);
                out[i] = { tag: "v128", val: [lo, hi] };
                break;
            }
            case "funcref":
                out[i] = { tag: "funcref", val: undefined };
                break;
            case "externref":
                out[i] = { tag: "externref", val: undefined };
                break;
            default:
                throw new Error(`decodeFrame: unhandled type ${tt}`);
        }
    }
    return out;
}
