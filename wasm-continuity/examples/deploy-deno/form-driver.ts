// Form-recovery workload driver — the runtime-guest speaks a tagged
// value-frame wire (byte-for-byte the same as
// `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs`); this
// module knows just enough of it to round-trip the six field-read /
// five field-mutate / snapshot / hydrate exports the form-recovery
// component publishes at `wasm-continuity:form-recovery/form`.
//
// Ported verbatim from the browser demo at
// `~/git/wit-js-bindgen/examples/wasmos-browser/form-recovery/main.mjs`
// (§ "WasmCM value-frame codec"). Identical copy of the Cloudflare
// Workers demo's `examples/deploy-cloudflare-workers/src/form-driver.ts`
// — the WasmCM value-frame wire is runtime-agnostic, so every lane
// (Deno, Workers, browser) uses the same codec. If the component
// grows a new export that needs a tag not implemented here, copy the
// additional arms from
// `~/git/wasmos/tests/fixtures/e2e-node-to-wasmtime/src/codec.mjs`
// and mirror the change into the sibling lanes.

const TAG_BOOL = 0;
const TAG_U8 = 2;
const TAG_U32 = 6;
const TAG_STRING = 12;
const TAG_LIST = 13;
const TAG_RESULT = 18;
const TAG_ENUM = 20;

const IFACE = 'wasm-continuity:form-recovery/form';

const utf8Encoder = new TextEncoder();
// Workers-types TextDecoderConstructorOptions requires ignoreBOM; the
// browser lib's is looser. Fatal decodes still throw on malformed
// UTF-8 either way.
const utf8Decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: false });

export type Value =
  | { tag: 'bool'; val: boolean }
  | { tag: 'u32'; val: number }
  | { tag: 'string'; val: string }
  | { tag: 'enum'; case: string; caseIndex: number }
  | { tag: 'bytes'; val: Uint8Array }
  | { tag: 'bytes-as-list'; val: Uint8Array }
  | {
    tag: 'result';
    ok: boolean;
    payload?: Value;
  };

export type Priority = 'low' | 'normal' | 'high';
export const PRIORITIES: readonly Priority[] = ['low', 'normal', 'high'] as const;

export interface FormState {
  title: string;
  body: string;
  priority: Priority;
  cursor: number;
  dirty: boolean;
}

function encodeValue(chunks: Uint8Array[], v: Value): number {
  switch (v.tag) {
    case 'string': {
      const bytes = utf8Encoder.encode(v.val);
      const buf = new Uint8Array(4 + 4 + bytes.byteLength);
      const dv = new DataView(buf.buffer);
      dv.setUint32(0, TAG_STRING, true);
      dv.setUint32(4, bytes.byteLength, true);
      buf.set(bytes, 8);
      chunks.push(buf);
      return buf.byteLength;
    }
    case 'u32': {
      const buf = new Uint8Array(8);
      const dv = new DataView(buf.buffer);
      dv.setUint32(0, TAG_U32, true);
      dv.setUint32(4, v.val >>> 0, true);
      chunks.push(buf);
      return 8;
    }
    case 'enum': {
      const nameBytes = utf8Encoder.encode(v.case);
      const buf = new Uint8Array(4 + 4 + 4 + nameBytes.byteLength);
      const dv = new DataView(buf.buffer);
      dv.setUint32(0, TAG_ENUM, true);
      dv.setUint32(4, v.caseIndex >>> 0, true);
      dv.setUint32(8, nameBytes.byteLength, true);
      buf.set(nameBytes, 12);
      chunks.push(buf);
      return buf.byteLength;
    }
    case 'bytes-as-list': {
      // list<u8> encoded as [TAG_LIST | count | (TAG_U8 | u8) * count]
      const src = v.val;
      const buf = new Uint8Array(4 + 4 + src.length * 5);
      const dv = new DataView(buf.buffer);
      dv.setUint32(0, TAG_LIST, true);
      dv.setUint32(4, src.length, true);
      let o = 8;
      for (const b of src) {
        dv.setUint32(o, TAG_U8, true);
        buf[o + 4] = b & 0xff;
        o += 5;
      }
      chunks.push(buf);
      return buf.byteLength;
    }
    default:
      throw new Error(`encodeValue: unsupported tag ${(v as { tag: string }).tag}`);
  }
}

export function encodeFrame(values: Value[]): Uint8Array {
  if (values.length === 0) return new Uint8Array(0);
  const chunks: Uint8Array[] = [];
  let length = 4; // total_bytes placeholder
  const count = new Uint8Array(4);
  new DataView(count.buffer).setUint32(0, values.length, true);
  chunks.push(count);
  length += 4;
  for (const v of values) length += encodeValue(chunks, v);
  const buf = new Uint8Array(length);
  new DataView(buf.buffer).setUint32(0, length, true);
  let off = 4;
  for (const c of chunks) {
    buf.set(c, off);
    off += c.byteLength;
  }
  return buf;
}

function decodeValue(
  bytes: Uint8Array,
  dv: DataView,
  pos: number,
): { value: Value; next: number } {
  const tag = dv.getUint32(pos, true);
  pos += 4;
  switch (tag) {
    case TAG_BOOL:
      return { value: { tag: 'bool', val: bytes[pos] === 1 }, next: pos + 1 };
    case TAG_U32: {
      const val = dv.getUint32(pos, true);
      return { value: { tag: 'u32', val }, next: pos + 4 };
    }
    case TAG_STRING: {
      const len = dv.getUint32(pos, true);
      pos += 4;
      const val = len === 0 ? '' : utf8Decoder.decode(bytes.subarray(pos, pos + len));
      return { value: { tag: 'string', val }, next: pos + len };
    }
    case TAG_ENUM: {
      const caseIndex = dv.getUint32(pos, true);
      pos += 4;
      const nameLen = dv.getUint32(pos, true);
      pos += 4;
      const caseName = utf8Decoder.decode(bytes.subarray(pos, pos + nameLen));
      return {
        value: { tag: 'enum', case: caseName, caseIndex },
        next: pos + nameLen,
      };
    }
    case TAG_LIST: {
      const count = dv.getUint32(pos, true);
      pos += 4;
      const items = new Uint8Array(count);
      // Fast path: guest returns `list<u8>` for `snapshot` and every
      // list element is `[TAG_U8 | u8]` = 5 bytes.
      for (let i = 0; i < count; i++) {
        const elemTag = dv.getUint32(pos, true);
        pos += 4;
        if (elemTag !== TAG_U8) {
          throw new Error(`decodeValue: list expected TAG_U8 elements, got tag ${elemTag}`);
        }
        items[i] = bytes[pos];
        pos += 1;
      }
      return { value: { tag: 'bytes', val: items }, next: pos };
    }
    case TAG_RESULT: {
      const isOk = bytes[pos] === 1;
      pos += 1;
      const hasPayload = bytes[pos] === 1;
      pos += 1;
      let payload: Value | undefined;
      if (hasPayload) {
        const inner = decodeValue(bytes, dv, pos);
        payload = inner.value;
        pos = inner.next;
      }
      return { value: { tag: 'result', ok: isOk, payload }, next: pos };
    }
    default:
      throw new Error(`decodeValue: unsupported tag ${tag} at pos ${pos - 4}`);
  }
}

export function decodeFrame(bytes: Uint8Array): Value[] {
  if (bytes.byteLength === 0) return [];
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let pos = 4; // skip total_bytes header
  const count = dv.getUint32(pos, true);
  pos += 4;
  const out: Value[] = [];
  for (let i = 0; i < count; i++) {
    const { value, next } = decodeValue(bytes, dv, pos);
    out.push(value);
    pos = next;
  }
  return out;
}

export function priorityEnum(name: Priority): Value {
  const caseIndex = PRIORITIES.indexOf(name);
  if (caseIndex < 0) throw new Error(`bad priority ${name}`);
  return { tag: 'enum', case: name, caseIndex };
}

// -----------------------------------------------------------------
// FormDriver — thin wrapper over the runtime-guest driver that
// speaks the form-recovery component's WIT exports directly.
// -----------------------------------------------------------------

export interface RuntimeDriver {
  callExport(instanceHandle: number, name: string, argFrame: Uint8Array): Uint8Array;
}

export class FormDriver {
  private readonly driver: RuntimeDriver;
  private readonly instanceHandle: number;

  constructor(driver: RuntimeDriver, instanceHandle: number) {
    this.driver = driver;
    this.instanceHandle = instanceHandle;
  }

  private call(fn: string, argValues: Value[]): Value[] {
    const argFrame = encodeFrame(argValues);
    const raw = this.driver.callExport(this.instanceHandle, `${IFACE}#${fn}`, argFrame);
    return decodeFrame(raw);
  }

  private oneOf<T extends Value['tag']>(fn: string, tag: T): Extract<Value, { tag: T }> {
    const out = this.call(fn, []);
    if (out.length !== 1 || out[0].tag !== tag) {
      throw new Error(`${fn}: expected ${tag}, got ${JSON.stringify(out)}`);
    }
    return out[0] as Extract<Value, { tag: T }>;
  }

  setTitle(title: string): void {
    this.call('set-title', [{ tag: 'string', val: title }]);
  }
  setBody(body: string): void {
    this.call('set-body', [{ tag: 'string', val: body }]);
  }
  setPriority(p: Priority): void {
    this.call('set-priority', [priorityEnum(p)]);
  }
  setCursor(offset: number): void {
    this.call('set-cursor', [{ tag: 'u32', val: offset >>> 0 }]);
  }
  markSaved(): void {
    this.call('mark-saved', []);
  }

  readTitle(): string {
    return this.oneOf('read-title', 'string').val;
  }
  readBody(): string {
    return this.oneOf('read-body', 'string').val;
  }
  readPriority(): Priority {
    const c = this.oneOf('read-priority', 'enum').case;
    if (c !== 'low' && c !== 'normal' && c !== 'high') {
      throw new Error(`read-priority: unknown case ${c}`);
    }
    return c;
  }
  readCursor(): number {
    return this.oneOf('read-cursor', 'u32').val;
  }
  readDirty(): boolean {
    return this.oneOf('read-dirty', 'bool').val;
  }

  snapshot(): Uint8Array {
    return this.oneOf('snapshot', 'bytes').val;
  }

  hydrate(bytes: Uint8Array): void {
    const out = this.call('hydrate', [{ tag: 'bytes-as-list', val: bytes }]);
    if (out.length !== 1 || out[0].tag !== 'result') {
      throw new Error(`hydrate: expected result, got ${JSON.stringify(out)}`);
    }
    const r = out[0];
    if (!r.ok) {
      const msg = r.payload?.tag === 'string' ? r.payload.val : JSON.stringify(r.payload);
      throw new Error(`hydrate rejected: ${msg}`);
    }
  }

  readAll(): FormState {
    return {
      title: this.readTitle(),
      body: this.readBody(),
      priority: this.readPriority(),
      cursor: this.readCursor(),
      dirty: this.readDirty(),
    };
  }
}
