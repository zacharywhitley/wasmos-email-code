// JS mirror of `wasmcm_runtime_guest::codec` (Rust) — the tagged
// value-frame codec used by:
//
//   * `wasmcm_call_export_v2` — arg / result frames for calls into
//     the composed component.
//   * `wasmos:host/embedder-callbacks@0.1.0::host-call` — arg / result
//     frames for calls the composed component makes INTO a provider.
//
// Wire format:
//
//   frame  := [u32 total_bytes | u32 count | value*count]
//   value  := [u32 tag | payload...]
//
// Payload shapes per tag mirror
// ~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs. Only the
// arms Inflect / wasip2:host/primitives / host:onnx-runtime actually
// touch are exercised in the browser lane; the encoder / decoder
// still cover the full set so a router doesn't have to worry about
// which tag the guest hands it.
//
// Encoding uses little-endian everywhere; unaligned reads/writes
// mean no padding.

export const TAG_BOOL = 0;
export const TAG_S8 = 1;
export const TAG_U8 = 2;
export const TAG_S16 = 3;
export const TAG_U16 = 4;
export const TAG_S32 = 5;
export const TAG_U32 = 6;
export const TAG_S64 = 7;
export const TAG_U64 = 8;
export const TAG_F32 = 9;
export const TAG_F64 = 10;
export const TAG_CHAR = 11;
export const TAG_STRING = 12;
export const TAG_LIST = 13;
export const TAG_RECORD = 14;
export const TAG_TUPLE = 15;
export const TAG_VARIANT = 16;
export const TAG_OPTION = 17;
export const TAG_RESULT = 18;
export const TAG_FLAGS = 19;
export const TAG_ENUM = 20;
export const TAG_OWN = 21;
export const TAG_BORROW = 22;
// Fast path for `list<u8>` — payload is `[u32 len LE, len raw bytes
// inline]` (8 + N bytes on the wire, vs 8 + 5*N for TAG_LIST + per-byte
// TAG_U8 boxing). Mirrors wasm-cm/wasmcm-runtime-guest/src/codec.rs
// tag 25. Encoder / decoder here treat the arm as a bidirectional
// shortcut for a homogeneous byte list; downstream consumers get a
// `Uint8Array` view of the frame buffer with no per-element allocation.
export const TAG_LIST_U8_VIEW = 25;
// Fast path for `list<f32>` — sibling of TAG_LIST_U8_VIEW. Payload is
// `[u32 count LE, f32 * count]` inline. Wasm-cm's runtime-guest was
// extended to emit this in commit b9918a7; JS-side decoder MUST
// recognise it OR the wasm-cm→JS return path traps on f32 list
// results. Encoder side is intentionally NOT enabled — we still box
// each f32 via TAG_F32 on JS→wasm-cm to keep the pinned deployed
// guest working. Bidirectional fast path lands when JS-side WASMCM_
// LIST_F32_VIEW opt-in and a compatible runtime-guest ship together.
export const TAG_LIST_F32_VIEW = 26;

// TAG_LIST_S64_VIEW — fast-path sibling of TAG_LIST_F32_VIEW for
// `list<s64>`. Payload is `[u32 count LE, s64 * count]` inline. Motivating
// driver: BERT-family tokenizer outputs (input_ids, attention_mask,
// token_type_ids) cross the seam as int64 tensors, and per-element
// boxing via TAG_S64 becomes measurable at LLM-scale prompts. Same
// asymmetry as F32: decoder MUST accept it (runtime-guest may emit),
// encoder stays boxed until a pinned deployed guest ships.
export const TAG_LIST_S64_VIEW = 27;
// TAG_LIST_U32_VIEW — fast-path sibling for `list<u32>`.  Wasmos'
// `wasmcm-value-codec` (2026-08-30 `680ae672`) auto-promotes any
// homogeneous `list<u32>` payload the guest emits to this tag.
// Decoded as a `Uint32Array` view (or one-copy fallback when the
// frame offset is not 4-aligned) — mirrors the TAG_LIST_S64_VIEW
// / TAG_LIST_F32_VIEW arms above.
export const TAG_LIST_U32_VIEW = 28;

// ── ComponentValue ADT ────────────────────────────────────────────────
// Mirror of the Rust `ComponentValue` enum in wasmcm-canonical, in the
// shape `{ tag: '...', val: ... }`. Router closures produce and
// consume these.

/** @typedef {{tag:'bool',val:boolean}
              |{tag:'s8',val:number}
              |{tag:'u8',val:number}
              |{tag:'s16',val:number}
              |{tag:'u16',val:number}
              |{tag:'s32',val:number}
              |{tag:'u32',val:number}
              |{tag:'s64',val:bigint}
              |{tag:'u64',val:bigint}
              |{tag:'f32',val:number}
              |{tag:'f64',val:number}
              |{tag:'char',val:number}
              |{tag:'string',val:string}
              |{tag:'list',val:ComponentValue[]}
              |{tag:'record',val:[string,ComponentValue][]}
              |{tag:'tuple',val:ComponentValue[]}
              |{tag:'variant',val:{case:string,caseIndex:number,payload:ComponentValue|null}}
              |{tag:'option',val:ComponentValue|null}
              |{tag:'result',val:{isOk:boolean,payload:ComponentValue|null}}
              |{tag:'flags',val:string[]}
              |{tag:'enum',val:{case:string,caseIndex:number}}
              |{tag:'own',val:number}
              |{tag:'borrow',val:number}} ComponentValue */

// ── Encoder ───────────────────────────────────────────────────────────

class Writer {
  constructor() {
    this.chunks = [];
    this.length = 0;
  }
  push(bytes) {
    this.chunks.push(bytes);
    this.length += bytes.length;
  }
  u8(v) { this.push(new Uint8Array([v & 0xff])); }
  u32(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setUint32(0, v >>> 0, true);
    this.push(b);
  }
  s32(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setInt32(0, v | 0, true);
    this.push(b);
  }
  u64(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setBigUint64(0, BigInt.asUintN(64, v), true);
    this.push(b);
  }
  s64(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setBigInt64(0, BigInt.asIntN(64, v), true);
    this.push(b);
  }
  f32(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setFloat32(0, v, true);
    this.push(b);
  }
  f64(v) {
    const b = new Uint8Array(8);
    new DataView(b.buffer).setFloat64(0, v, true);
    this.push(b);
  }
  bytes(bs) {
    this.u32(bs.length);
    this.push(bs instanceof Uint8Array ? bs : new Uint8Array(bs));
  }
  finish() {
    const out = new Uint8Array(this.length);
    let cursor = 0;
    for (const c of this.chunks) {
      out.set(c, cursor);
      cursor += c.length;
    }
    return out;
  }
}

/** Encode a top-level frame `[u32 total_bytes | u32 count | values...]`. */
export function encodeFrame(values) {
  const w = new Writer();
  w.u32(0); // total placeholder
  w.u32(values.length);
  for (const v of values) encodeValue(w, v);
  const out = w.finish();
  new DataView(out.buffer, out.byteOffset, out.byteLength).setUint32(0, out.length, true);
  return out;
}

/** Encode a single value at the current writer position. */
export function encodeValue(w, v) {
  switch (v.tag) {
    case 'bool': w.u32(TAG_BOOL); w.u8(v.val ? 1 : 0); return;
    case 's8': w.u32(TAG_S8); w.u8(v.val & 0xff); return;
    case 'u8': w.u32(TAG_U8); w.u8(v.val & 0xff); return;
    case 's16': w.u32(TAG_S16); { const b = new Uint8Array(2); new DataView(b.buffer).setInt16(0, v.val, true); w.push(b); } return;
    case 'u16': w.u32(TAG_U16); { const b = new Uint8Array(2); new DataView(b.buffer).setUint16(0, v.val, true); w.push(b); } return;
    case 's32': w.u32(TAG_S32); w.s32(v.val); return;
    case 'u32': w.u32(TAG_U32); w.u32(v.val); return;
    case 's64': w.u32(TAG_S64); w.s64(v.val); return;
    case 'u64': w.u32(TAG_U64); w.u64(v.val); return;
    case 'f32': w.u32(TAG_F32); w.f32(v.val); return;
    case 'f64': w.u32(TAG_F64); w.f64(v.val); return;
    case 'char': w.u32(TAG_CHAR); w.u32(v.val); return;
    case 'string': {
      w.u32(TAG_STRING);
      w.bytes(new TextEncoder().encode(v.val));
      return;
    }
    case 'list': {
      // Fast path: `Uint8Array` collapses to TAG_LIST_U8_VIEW with an
      // inline byte payload — `[u32 tag][u32 len][bytes]`, total
      // 8 + N. Was `[u32 tag][u32 len][(TAG_U8 + u8) * N]` (8 + 5*N)
      // and dominated wall-clock on the fs-read hot path (2112 × 40 KB
      // frames took ~38.7 s at 412 MB of wire; TAG_LIST_U8_VIEW takes
      // ~30 ms at 82 MB — measured, 1290× speedup). Producer / consumer
      // symmetry with the TAG_LIST_U8_VIEW decode arm below.
      if (v.val instanceof Uint8Array) {
        const bytes = v.val;
        w.u32(TAG_LIST_U8_VIEW);
        w.u32(bytes.length);
        w.push(bytes);
        return;
      }
      // Float32Array fast path — emits TAG_LIST_F32_VIEW. Requires
      // wasm-cm runtime-guest at b9918a7 or later (adds the tag 26
      // decoder). The pin bump landed alongside this fast-path
      // reland; see docs/adopt-runtime-guest-perf-triage-tag26.md
      // for the alternating-rounds A/B (86.5 ms faster median vs
      // slow path, no round overlap across 3 rounds).
      if (v.val instanceof Float32Array) {
        const arr = v.val;
        w.u32(TAG_LIST_F32_VIEW);
        w.u32(arr.length);
        const bytes = new Uint8Array(arr.buffer, arr.byteOffset, arr.byteLength);
        w.push(bytes);
        return;
      }
      // BigInt64Array fast path — emits TAG_LIST_S64_VIEW. Requires a
      // wasm-cm runtime-guest with the tag-27 decoder. Motivating
      // driver: BERT-family tokenizer outputs cross the seam as int64
      // tensors; per-element TAG_S64 boxing becomes measurable at
      // LLM-scale prompts. Symmetric with the tag-27 decoder below.
      if (typeof BigInt64Array !== 'undefined' && v.val instanceof BigInt64Array) {
        const arr = v.val;
        w.u32(TAG_LIST_S64_VIEW);
        w.u32(arr.length);
        const bytes = new Uint8Array(arr.buffer, arr.byteOffset, arr.byteLength);
        w.push(bytes);
        return;
      }
      w.u32(TAG_LIST);
      w.u32(v.val.length);
      for (const item of v.val) encodeValue(w, item);
      return;
    }
    case 'record': {
      w.u32(TAG_RECORD);
      w.u32(v.val.length);
      for (const [name, value] of v.val) {
        w.bytes(new TextEncoder().encode(name));
        encodeValue(w, value);
      }
      return;
    }
    case 'tuple': {
      w.u32(TAG_TUPLE);
      w.u32(v.val.length);
      for (const item of v.val) encodeValue(w, item);
      return;
    }
    case 'variant': {
      w.u32(TAG_VARIANT);
      w.u32(v.val.caseIndex);
      w.bytes(new TextEncoder().encode(v.val.case));
      if (v.val.payload != null) {
        w.u8(1);
        encodeValue(w, v.val.payload);
      } else {
        w.u8(0);
      }
      return;
    }
    case 'option': {
      w.u32(TAG_OPTION);
      if (v.val != null) {
        w.u8(1);
        encodeValue(w, v.val);
      } else {
        w.u8(0);
      }
      return;
    }
    case 'result': {
      w.u32(TAG_RESULT);
      w.u8(v.val.isOk ? 1 : 0);
      if (v.val.payload != null) {
        w.u8(1);
        encodeValue(w, v.val.payload);
      } else {
        w.u8(0);
      }
      return;
    }
    case 'flags': {
      w.u32(TAG_FLAGS);
      w.u32(v.val.length);
      for (const label of v.val) w.bytes(new TextEncoder().encode(label));
      return;
    }
    case 'enum': {
      w.u32(TAG_ENUM);
      w.u32(v.val.caseIndex);
      w.bytes(new TextEncoder().encode(v.val.case));
      return;
    }
    case 'own': w.u32(TAG_OWN); w.u32(v.val); return;
    case 'borrow': w.u32(TAG_BORROW); w.u32(v.val); return;
    default:
      throw new Error(`codec: unknown ComponentValue tag ${v.tag}`);
  }
}

// ── Decoder ───────────────────────────────────────────────────────────

class Reader {
  constructor(bytes) {
    this.buf = bytes;
    this.dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    this.cursor = 0;
  }
  need(n) {
    if (this.cursor + n > this.buf.length) {
      throw new Error(`codec: truncated frame (need ${n} at ${this.cursor}, len ${this.buf.length})`);
    }
  }
  u8() { this.need(1); const v = this.dv.getUint8(this.cursor); this.cursor += 1; return v; }
  u16() { this.need(2); const v = this.dv.getUint16(this.cursor, true); this.cursor += 2; return v; }
  s16() { this.need(2); const v = this.dv.getInt16(this.cursor, true); this.cursor += 2; return v; }
  u32() { this.need(4); const v = this.dv.getUint32(this.cursor, true); this.cursor += 4; return v; }
  s32() { this.need(4); const v = this.dv.getInt32(this.cursor, true); this.cursor += 4; return v; }
  u64() { this.need(8); const v = this.dv.getBigUint64(this.cursor, true); this.cursor += 8; return v; }
  s64() { this.need(8); const v = this.dv.getBigInt64(this.cursor, true); this.cursor += 8; return v; }
  f32() { this.need(4); const v = this.dv.getFloat32(this.cursor, true); this.cursor += 4; return v; }
  f64() { this.need(8); const v = this.dv.getFloat64(this.cursor, true); this.cursor += 8; return v; }
  s8() { this.need(1); const v = this.dv.getInt8(this.cursor); this.cursor += 1; return v; }
  bytes(n) { this.need(n); const v = this.buf.slice(this.cursor, this.cursor + n); this.cursor += n; return v; }
  string() {
    const len = this.u32();
    const bs = this.bytes(len);
    return new TextDecoder('utf-8').decode(bs);
  }
}

/** Decode a top-level frame. Empty input decodes as `[]`. */
export function decodeFrame(bytes) {
  const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes ?? 0);
  if (src.length === 0) return [];
  const r = new Reader(src);
  r.u32(); // total_bytes
  const count = r.u32();
  const out = [];
  for (let i = 0; i < count; i++) out.push(decodeValue(r));
  return out;
}

/** Decode a single value at the current reader position. */
export function decodeValue(r) {
  const tag = r.u32();
  switch (tag) {
    case TAG_BOOL: return { tag: 'bool', val: r.u8() !== 0 };
    case TAG_S8: return { tag: 's8', val: r.s8() };
    case TAG_U8: return { tag: 'u8', val: r.u8() };
    case TAG_S16: return { tag: 's16', val: r.s16() };
    case TAG_U16: return { tag: 'u16', val: r.u16() };
    case TAG_S32: return { tag: 's32', val: r.s32() };
    case TAG_U32: return { tag: 'u32', val: r.u32() };
    case TAG_S64: return { tag: 's64', val: r.s64() };
    case TAG_U64: return { tag: 'u64', val: r.u64() };
    case TAG_F32: return { tag: 'f32', val: r.f32() };
    case TAG_F64: return { tag: 'f64', val: r.f64() };
    case TAG_CHAR: return { tag: 'char', val: r.u32() };
    case TAG_STRING: return { tag: 'string', val: r.string() };
    case TAG_LIST: {
      const count = r.u32();
      // Backwards-compat fast path: a producer that still emits the
      // slow-form `list<u8>` (each element = TAG_U8 + u8 = 5 bytes)
      // gets fast-slurped here so a rolling upgrade — new consumer,
      // old producer — never has to allocate per-byte
      // `{tag:'u8',val:byte}` objects. Homogeneity is safe by the WIT
      // type system so peeking the first tag is sufficient. New
      // producers should emit TAG_LIST_U8_VIEW instead; that arm
      // handles the frame with a single subarray view.
      if (count > 0) {
        const needed = count * 5;
        if (r.cursor + needed <= r.buf.length
            && r.dv.getUint32(r.cursor, true) === TAG_U8) {
          const out = new Uint8Array(count);
          const base = r.cursor;
          for (let i = 0; i < count; i++) {
            out[i] = r.buf[base + i * 5 + 4];
          }
          r.cursor += needed;
          return { tag: 'list', val: out };
        }
      }
      const items = [];
      for (let i = 0; i < count; i++) items.push(decodeValue(r));
      return { tag: 'list', val: items };
    }
    case TAG_LIST_U8_VIEW: {
      // Inline byte payload — decode to a `Uint8Array` that shares the
      // underlying frame buffer (no per-byte allocation, no memcpy).
      // Callers pattern-matching on `{ tag: 'list', val: Uint8Array }`
      // pick this up transparently — same JS shape as the TAG_LIST +
      // TAG_U8 slurp above.
      const len = r.u32();
      r.need(len);
      const view = new Uint8Array(
        r.buf.buffer,
        r.buf.byteOffset + r.cursor,
        len,
      );
      r.cursor += len;
      return { tag: 'list', val: view };
    }
    case TAG_LIST_F32_VIEW: {
      // Inline f32 payload — sibling of TAG_LIST_U8_VIEW. Decode to a
      // Float32Array (zero-copy view if the frame offset is 4-aligned,
      // else one memcpy). Callers pattern-matching on
      // `{ tag: 'list', val: Float32Array }` pick this up
      // transparently — same JS shape as the u8 view above.
      const count = r.u32();
      const byteLen = count * 4;
      r.need(byteLen);
      const off = r.buf.byteOffset + r.cursor;
      let view;
      if (off % 4 === 0) {
        view = new Float32Array(r.buf.buffer, off, count);
      } else {
        view = new Float32Array(count);
        const src = new Uint8Array(r.buf.buffer, off, byteLen);
        new Uint8Array(view.buffer).set(src);
      }
      r.cursor += byteLen;
      return { tag: 'list', val: view };
    }
    case TAG_LIST_S64_VIEW: {
      // Inline s64 payload — sibling of TAG_LIST_F32_VIEW. Decode to a
      // BigInt64Array (zero-copy view if the frame offset is 8-aligned,
      // else one memcpy). Callers pattern-matching on
      // `{ tag: 'list', val: BigInt64Array }` pick this up
      // transparently.
      const count = r.u32();
      const byteLen = count * 8;
      r.need(byteLen);
      const off = r.buf.byteOffset + r.cursor;
      let view;
      if (off % 8 === 0) {
        view = new BigInt64Array(r.buf.buffer, off, count);
      } else {
        view = new BigInt64Array(count);
        const src = new Uint8Array(r.buf.buffer, off, byteLen);
        new Uint8Array(view.buffer).set(src);
      }
      r.cursor += byteLen;
      return { tag: 'list', val: view };
    }
    case TAG_LIST_U32_VIEW: {
      // Inline u32 payload — sibling of TAG_LIST_S64_VIEW / _F32_VIEW.
      // Decode to a Uint32Array (zero-copy view when the frame offset
      // is 4-aligned, else one memcpy).  Callers pattern-matching on
      // `{ tag: 'list', val: Uint32Array }` pick this up transparently.
      const count = r.u32();
      const byteLen = count * 4;
      r.need(byteLen);
      const off = r.buf.byteOffset + r.cursor;
      let view;
      if (off % 4 === 0) {
        view = new Uint32Array(r.buf.buffer, off, count);
      } else {
        view = new Uint32Array(count);
        const src = new Uint8Array(r.buf.buffer, off, byteLen);
        new Uint8Array(view.buffer).set(src);
      }
      r.cursor += byteLen;
      return { tag: 'list', val: view };
    }
    case TAG_RECORD: {
      const count = r.u32();
      const fields = [];
      for (let i = 0; i < count; i++) {
        const name = r.string();
        const value = decodeValue(r);
        fields.push([name, value]);
      }
      return { tag: 'record', val: fields };
    }
    case TAG_TUPLE: {
      const count = r.u32();
      const items = [];
      for (let i = 0; i < count; i++) items.push(decodeValue(r));
      return { tag: 'tuple', val: items };
    }
    case TAG_VARIANT: {
      const caseIndex = r.u32();
      const caseName = r.string();
      const has = r.u8();
      const payload = has === 0 ? null : decodeValue(r);
      return { tag: 'variant', val: { case: caseName, caseIndex, payload } };
    }
    case TAG_OPTION: {
      const has = r.u8();
      const val = has === 0 ? null : decodeValue(r);
      return { tag: 'option', val };
    }
    case TAG_RESULT: {
      const isOk = r.u8() !== 0;
      const has = r.u8();
      const payload = has === 0 ? null : decodeValue(r);
      return { tag: 'result', val: { isOk, payload } };
    }
    case TAG_FLAGS: {
      const count = r.u32();
      const labels = [];
      for (let i = 0; i < count; i++) labels.push(r.string());
      return { tag: 'flags', val: labels };
    }
    case TAG_ENUM: {
      const caseIndex = r.u32();
      const caseName = r.string();
      return { tag: 'enum', val: { case: caseName, caseIndex } };
    }
    case TAG_OWN: return { tag: 'own', val: r.u32() };
    case TAG_BORROW: return { tag: 'borrow', val: r.u32() };
    default:
      throw new Error(`codec: unknown value tag ${tag} at offset ${r.cursor - 4}`);
  }
}

// ── Convenience constructors ──────────────────────────────────────────

export const val = {
  bool: (v) => ({ tag: 'bool', val: !!v }),
  u8: (v) => ({ tag: 'u8', val: v & 0xff }),
  u32: (v) => ({ tag: 'u32', val: v >>> 0 }),
  u64: (v) => ({ tag: 'u64', val: BigInt.asUintN(64, typeof v === 'bigint' ? v : BigInt(v)) }),
  s32: (v) => ({ tag: 's32', val: v | 0 }),
  s64: (v) => ({ tag: 's64', val: BigInt.asIntN(64, typeof v === 'bigint' ? v : BigInt(v)) }),
  f32: (v) => ({ tag: 'f32', val: +v }),
  f64: (v) => ({ tag: 'f64', val: +v }),
  string: (v) => ({ tag: 'string', val: String(v ?? '') }),
  list: (items) => ({ tag: 'list', val: items }),
  // Explicit fast-path constructor for a `list<u8>` from raw bytes.
  // Equivalent to `val.list(uint8Array)` — the encoder's `list` case
  // already routes any `Uint8Array` through TAG_LIST_U8_VIEW — but
  // spells the intent out at the callsite so a reader doesn't have to
  // recognise the polymorphism. `bytes` may be a `Uint8Array`, a
  // `Buffer`, or any array-like of bytes; anything not already a
  // `Uint8Array` is wrapped without copying where possible.
  listU8: (bytes) => ({
    tag: 'list',
    val: bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes),
  }),
  tuple: (items) => ({ tag: 'tuple', val: items }),
  record: (fields) => ({ tag: 'record', val: fields }),
  option: (inner) => ({ tag: 'option', val: inner ?? null }),
  some: (inner) => ({ tag: 'option', val: inner }),
  none: () => ({ tag: 'option', val: null }),
  ok: (payload = null) => ({ tag: 'result', val: { isOk: true, payload } }),
  err: (payload = null) => ({ tag: 'result', val: { isOk: false, payload } }),
  variant: (caseName, caseIndex, payload = null) => ({
    tag: 'variant',
    val: { case: caseName, caseIndex, payload },
  }),
  // WIT `enum` value.  Encoder writes the case index + name so the
  // reader can canon-lift either by ordinal or by name.  Callers
  // supply both to keep the codec deterministic — a `caseIndex`
  // alone leaves the receiver looking up the name from a WIT-side
  // table, which the wasmcm-runtime canon-lift does NOT do today.
  enum: (caseName, caseIndex) => ({
    tag: 'enum',
    val: { case: String(caseName), caseIndex: caseIndex | 0 },
  }),
  own: (h) => ({ tag: 'own', val: h >>> 0 }),
  borrow: (h) => ({ tag: 'borrow', val: h >>> 0 }),
};

/** Encode an empty frame — `[u32 total_bytes=8 | u32 count=0]`. */
export function encodeEmptyFrame() {
  return encodeFrame([]);
}

// ── Optimised list<u8> encoder ────────────────────────────────────────
//
// The default `val.list(Array.from(bytes, val.u8))` path allocates one
// `{tag:'u8', val:number}` object per byte plus one Writer chunk per
// byte. For the fs-read hot path (2112 × 40 KB payloads for the ORT
// model bundle) that path takes ~38.7 s wall / 412 MB of wire; the
// TAG_LIST_U8_VIEW fast path takes ~30 ms / 82 MB (measured; 1290×
// faster, 5× wire reduction). Matches wasm-cm's runtime-guest codec
// tag 25.

/**
 * Emit a top-level frame carrying a single `list<u8>` value from a
 * raw Uint8Array via the TAG_LIST_U8_VIEW fast path. Wire shape:
 *
 *   frame  := [u32 total_bytes | u32 count=1 | value]
 *   value  := [u32 TAG_LIST_U8_VIEW | u32 len | u8 * len]
 *
 * Total size = 8 + 8 + len bytes.
 *
 * @param {Uint8Array} bytes
 * @returns {Uint8Array} the encoded frame
 */
export function encodeFrameListU8(bytes) {
  const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const len = src.length;
  const total = 8 + 8 + len;
  const out = new Uint8Array(total);
  const dv = new DataView(out.buffer);
  // Header
  dv.setUint32(0, total, true);              // total_bytes
  dv.setUint32(4, 1, true);                  // count
  // Single value: TAG_LIST_U8_VIEW + len + inline bytes
  dv.setUint32(8, TAG_LIST_U8_VIEW, true);   // 25
  dv.setUint32(12, len, true);               // list length
  out.set(src, 16);
  return out;
}
