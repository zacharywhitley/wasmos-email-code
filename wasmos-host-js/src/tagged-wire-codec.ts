/**
 * Value-frame codec for the wasm-cm runtime-guest's tagged wire —
 * see `wasm-cm/crates/wasmcm-value-codec/src/codec.rs`.
 *
 * The runtime-guest scaffold in `@tegmentum/wasmos-browser` speaks
 * this codec to and from host-provider routers registered via
 * `driver.registerHostProvider` + `driver.registerRouter`. This
 * module gives host-side JS consumers the encode/decode helpers so
 * they don't have to hand-roll the byte layout each time.
 *
 * Frame shape: `[u32 total_bytes | u32 count | value*]`
 *   - each value: `[u32 tag | payload...]`
 *
 * Only the tags host-provider routers commonly need are implemented
 * — the full universe of wasm-cm value tags is larger.
 *
 * @see wasm-cm/crates/wasmcm-value-codec/src/codec.rs
 */

// -----------------------------------------------------------------
// Tag constants — mirror the Rust codec.
// -----------------------------------------------------------------

export const TAG_BOOL = 0
export const TAG_S8 = 1
export const TAG_U8 = 2
export const TAG_S16 = 3
export const TAG_U16 = 4
export const TAG_S32 = 5
export const TAG_U32 = 6
export const TAG_S64 = 7
export const TAG_U64 = 8
export const TAG_STRING = 12
export const TAG_LIST = 13
export const TAG_RECORD = 14
export const TAG_TUPLE = 15
export const TAG_VARIANT = 16
export const TAG_OPTION = 17
export const TAG_RESULT = 18
export const TAG_ENUM = 20
export const TAG_OWN = 21
export const TAG_BORROW = 22
export const TAG_STREAM = 23

// -----------------------------------------------------------------
// Decoded value shape — a small tagged sum type in JS.
// -----------------------------------------------------------------

export type Value =
  | { kind: 'bool'; val: boolean }
  | { kind: 'u8'; val: number }
  | { kind: 'u16'; val: number }
  | { kind: 'u32'; val: number }
  | { kind: 'u64'; val: bigint }
  | { kind: 'string'; val: string }
  | { kind: 'list'; items: Value[] }
  | { kind: 'record'; fields: Record<string, Value> }
  | { kind: 'variant'; caseIndex: number; caseName: string; payload?: Value }
  | { kind: 'option'; payload?: Value }
  | { kind: 'result'; ok: boolean; payload?: Value }
  | { kind: 'enum'; caseIndex: number; caseName: string }
  | { kind: 'own'; handle: number }
  | { kind: 'borrow'; handle: number }
  | { kind: 'stream'; handle: number }

interface Cursor {
  view: DataView
  bytes: Uint8Array
  pos: number
}

function readU8(c: Cursor): number {
  const v = c.bytes[c.pos++]
  return v ?? 0
}
function readU16(c: Cursor): number {
  const v = c.view.getUint16(c.pos, true)
  c.pos += 2
  return v
}
function readU32(c: Cursor): number {
  const v = c.view.getUint32(c.pos, true)
  c.pos += 4
  return v
}
function readU64(c: Cursor): bigint {
  const v = c.view.getBigUint64(c.pos, true)
  c.pos += 8
  return v
}
function readString(c: Cursor): string {
  const len = readU32(c)
  const s = new TextDecoder().decode(c.bytes.subarray(c.pos, c.pos + len))
  c.pos += len
  return s
}

export function readValue(c: Cursor): Value {
  const tag = readU32(c)
  switch (tag) {
    case TAG_BOOL:
      return { kind: 'bool', val: readU8(c) === 1 }
    case TAG_U8:
      return { kind: 'u8', val: readU8(c) }
    case TAG_U16:
      return { kind: 'u16', val: readU16(c) }
    case TAG_U32:
      return { kind: 'u32', val: readU32(c) }
    case TAG_U64:
      return { kind: 'u64', val: readU64(c) }
    case TAG_STRING:
      return { kind: 'string', val: readString(c) }
    case TAG_LIST: {
      const count = readU32(c)
      const items: Value[] = []
      for (let i = 0; i < count; i++) items.push(readValue(c))
      return { kind: 'list', items }
    }
    case TAG_RECORD: {
      const count = readU32(c)
      const fields: Record<string, Value> = {}
      for (let i = 0; i < count; i++) {
        const name = readString(c)
        fields[name] = readValue(c)
      }
      return { kind: 'record', fields }
    }
    case TAG_VARIANT: {
      const caseIndex = readU32(c)
      const caseName = readString(c)
      const hasPayload = readU8(c)
      const payload = hasPayload === 1 ? readValue(c) : undefined
      return { kind: 'variant', caseIndex, caseName, payload }
    }
    case TAG_OPTION: {
      const hasPayload = readU8(c)
      const payload = hasPayload === 1 ? readValue(c) : undefined
      return { kind: 'option', payload }
    }
    case TAG_RESULT: {
      const isOk = readU8(c) === 1
      const hasPayload = readU8(c)
      const payload = hasPayload === 1 ? readValue(c) : undefined
      return { kind: 'result', ok: isOk, payload }
    }
    case TAG_ENUM: {
      const caseIndex = readU32(c)
      const caseName = readString(c)
      return { kind: 'enum', caseIndex, caseName }
    }
    case TAG_OWN:
      return { kind: 'own', handle: readU32(c) }
    case TAG_BORROW:
      return { kind: 'borrow', handle: readU32(c) }
    case TAG_STREAM:
      return { kind: 'stream', handle: readU32(c) }
    default:
      throw new Error(`tagged-wire-codec: unsupported tag ${tag} at pos ${c.pos - 4}`)
  }
}

/** Decode a full frame — `[total | count | value*]` — into an array of values. */
export function decodeFrame(frame: Uint8Array): Value[] {
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength)
  const c: Cursor = { view, bytes: frame, pos: 0 }
  readU32(c) // total_bytes
  const count = readU32(c)
  const out: Value[] = []
  for (let i = 0; i < count; i++) out.push(readValue(c))
  return out
}

// -----------------------------------------------------------------
// Encoders — grow-a-buffer pattern.
// -----------------------------------------------------------------

class Writer {
  private chunks: number[] = []

  u8(v: number): void {
    this.chunks.push(v & 0xff)
  }
  u16(v: number): void {
    this.chunks.push(v & 0xff, (v >> 8) & 0xff)
  }
  u32(v: number): void {
    this.chunks.push(v & 0xff, (v >> 8) & 0xff, (v >> 16) & 0xff, (v >> 24) & 0xff)
  }
  u64(v: bigint): void {
    for (let i = 0; i < 8; i++) {
      this.chunks.push(Number((v >> BigInt(i * 8)) & BigInt(0xff)))
    }
  }
  bytes(b: Uint8Array): void {
    for (let i = 0; i < b.length; i++) this.chunks.push(b[i]!)
  }
  string(s: string): void {
    const bytes = new TextEncoder().encode(s)
    this.u32(bytes.length)
    this.bytes(bytes)
  }
  toArray(): Uint8Array {
    return new Uint8Array(this.chunks)
  }
}

export function encodeValue(w: Writer, v: Value): void {
  switch (v.kind) {
    case 'bool':
      w.u32(TAG_BOOL)
      w.u8(v.val ? 1 : 0)
      break
    case 'u8':
      w.u32(TAG_U8)
      w.u8(v.val)
      break
    case 'u16':
      w.u32(TAG_U16)
      w.u16(v.val)
      break
    case 'u32':
      w.u32(TAG_U32)
      w.u32(v.val)
      break
    case 'u64':
      w.u32(TAG_U64)
      w.u64(v.val)
      break
    case 'string':
      w.u32(TAG_STRING)
      w.string(v.val)
      break
    case 'list':
      w.u32(TAG_LIST)
      w.u32(v.items.length)
      for (const item of v.items) encodeValue(w, item)
      break
    case 'record': {
      const entries = Object.entries(v.fields)
      w.u32(TAG_RECORD)
      w.u32(entries.length)
      for (const [name, val] of entries) {
        w.string(name)
        encodeValue(w, val)
      }
      break
    }
    case 'variant':
      w.u32(TAG_VARIANT)
      w.u32(v.caseIndex)
      w.string(v.caseName)
      if (v.payload !== undefined) {
        w.u8(1)
        encodeValue(w, v.payload)
      } else {
        w.u8(0)
      }
      break
    case 'option':
      w.u32(TAG_OPTION)
      if (v.payload !== undefined) {
        w.u8(1)
        encodeValue(w, v.payload)
      } else {
        w.u8(0)
      }
      break
    case 'result':
      w.u32(TAG_RESULT)
      w.u8(v.ok ? 1 : 0)
      if (v.payload !== undefined) {
        w.u8(1)
        encodeValue(w, v.payload)
      } else {
        w.u8(0)
      }
      break
    case 'enum':
      w.u32(TAG_ENUM)
      w.u32(v.caseIndex)
      w.string(v.caseName)
      break
    case 'own':
      w.u32(TAG_OWN)
      w.u32(v.handle)
      break
    case 'borrow':
      w.u32(TAG_BORROW)
      w.u32(v.handle)
      break
    case 'stream':
      w.u32(TAG_STREAM)
      w.u32(v.handle)
      break
  }
}

/** Encode a frame — `[total | count | value*]`. */
export function encodeFrame(values: Value[]): Uint8Array {
  const w = new Writer()
  for (const v of values) encodeValue(w, v)
  const body = w.toArray()
  const total = 8 + body.byteLength
  const out = new Uint8Array(total)
  const dv = new DataView(out.buffer)
  dv.setUint32(0, total, true)
  dv.setUint32(4, values.length, true)
  out.set(body, 8)
  return out
}

/** Convenience: the empty single-frame `[total=8 | count=0]`. */
export function emptyFrame(): Uint8Array {
  return encodeFrame([])
}
