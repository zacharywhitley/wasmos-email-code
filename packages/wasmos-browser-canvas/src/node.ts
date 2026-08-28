// Node-side implementation of browser:canvas@0.1.0.
//
// # Scope
//
// In-memory pixel-buffer emulator sufficient to satisfy the
// "wasm module probes browser DOM at load and never actually
// renders anything" case — the concrete driver was
// `@mediapipe/tasks-vision`'s Emscripten module failing at
// `ReferenceError: document is not defined` in Node.
//
// Does NOT do real 2D rendering — no font measurement, no path
// operations, no gradients, no image decode. Callers that need any
// of that should either (a) grow this file with real functionality
// or (b) delegate to `@napi-rs/canvas` from a separate node-native
// implementation.
//
// # What "in-memory pixel-buffer" means
//
// Each `Canvas` owns a `Uint8ClampedArray` of `4 * width * height`
// bytes. `Context2D.getImageData` reads from it; `putImageData`
// writes to it; `drawImageCanvas` memcpys between two canvases'
// backing buffers with clipping. No compositing, blend modes, or
// alpha handling beyond straight byte copy — the browser's rich
// alpha-blending is out of scope for v0.1.
//
// # Emscripten-probe hardening
//
// Emscripten's canvas polyfill probes a specific set of
// canvas methods at instantiate time and errors out if any are
// missing. This impl exposes:
//   - width / height getters + setters
//   - getContext('2d')
//   - getImageData / putImageData
//   - drawImage (canvas-to-canvas variant only)
//   - toBlob (PNG only, minimal encoder)
// Additional probes (getContext('webgl'), captureStream, etc.) are
// out of scope — a caller that needs them should extend the WIT
// (see `browser:canvas` docstring for the "grows on demand"
// discipline).

import type {
  BrowserCanvasCanvas,
  BrowserCanvasTypes,
  CanvasError,
  CanvasInstance,
  Context2dInstance,
  DocumentInstance,
  ImageData as WitImageData,
  Impls,
  Rect,
} from './generated/browser-canvas.impl.d.ts';

// -----------------------------------------------------------------------------
// Result helpers — mirror the generated `{ tag: "ok" | "err" }` shape.
// -----------------------------------------------------------------------------

function ok<T>(val: T): { tag: 'ok'; val: T } {
  return { tag: 'ok', val };
}

function okVoid(): { tag: 'ok' } {
  return { tag: 'ok' };
}

function err(kind: CanvasError['tag'], detail: string): { tag: 'err'; val: CanvasError } {
  return { tag: 'err', val: { tag: kind, val: detail } as CanvasError };
}

// -----------------------------------------------------------------------------
// Node Canvas — in-memory pixel-buffer implementation.
// -----------------------------------------------------------------------------

class NodeCanvas implements CanvasInstance {
  private _width = 300;
  private _height = 150;
  private _buf: Uint8ClampedArray = new Uint8ClampedArray(300 * 150 * 4);
  private _ctx: NodeContext2D | null = null;

  width(): number {
    return this._width;
  }

  setWidth(w: number): void {
    this._width = Math.max(0, Math.floor(w));
    this._resizeBuffer();
  }

  height(): number {
    return this._height;
  }

  setHeight(h: number): void {
    this._height = Math.max(0, Math.floor(h));
    this._resizeBuffer();
  }

  getContext2d(): { tag: 'ok'; val: Context2dInstance } | { tag: 'err'; val: CanvasError } {
    if (this._ctx === null) {
      this._ctx = new NodeContext2D(this);
    }
    return ok(this._ctx);
  }

  toBlobPng(): { tag: 'ok'; val: number[] } | { tag: 'err'; val: CanvasError } {
    // Minimal PNG encoder — v0.1 emits an uncompressed IDAT chunk
    // wrapped in the standard PNG framing. Not the smallest possible
    // output; sufficient for a browser tool that just wants "some
    // PNG bytes back."
    try {
      const bytes = encodeUncompressedPng(this._width, this._height, this._buf);
      return ok(Array.from(bytes));
    } catch (e) {
      return err('backend-error', `PNG encode failed: ${(e as Error).message}`);
    }
  }

  // Package-internal accessors for Context2D collaboration.
  _rawBuf(): Uint8ClampedArray {
    return this._buf;
  }

  _rawWidth(): number {
    return this._width;
  }

  _rawHeight(): number {
    return this._height;
  }

  private _resizeBuffer(): void {
    // Setting width/height RESETS the buffer (spec behavior — the
    // canvas contents clear on dimension change).
    this._buf = new Uint8ClampedArray(this._width * this._height * 4);
  }
}

// -----------------------------------------------------------------------------
// Node Context2D — get/put/draw-image on the parent canvas's buffer.
// -----------------------------------------------------------------------------

class NodeContext2D implements Context2dInstance {
  constructor(private readonly canvas: NodeCanvas) {}

  getImageData(
    region: Rect,
  ): { tag: 'ok'; val: WitImageData } | { tag: 'err'; val: CanvasError } {
    const w = region.width | 0;
    const h = region.height | 0;
    if (w === 0 || h === 0) {
      return err('invalid-image-data', 'zero-dimension region');
    }
    const src = this.canvas._rawBuf();
    const srcW = this.canvas._rawWidth();
    const srcH = this.canvas._rawHeight();
    const out = new Uint8ClampedArray(w * h * 4);

    // Per WHATWG: out-of-bounds source pixels are transparent-black
    // (already zero in a fresh Uint8ClampedArray, so nothing to do).
    for (let dy = 0; dy < h; dy++) {
      const sy = region.y + dy;
      if (sy < 0 || sy >= srcH) continue;
      for (let dx = 0; dx < w; dx++) {
        const sx = region.x + dx;
        if (sx < 0 || sx >= srcW) continue;
        const si = (sy * srcW + sx) * 4;
        const di = (dy * w + dx) * 4;
        out[di] = src[si];
        out[di + 1] = src[si + 1];
        out[di + 2] = src[si + 2];
        out[di + 3] = src[si + 3];
      }
    }
    return ok({ data: Array.from(out), width: w, height: h });
  }

  putImageData(
    image: WitImageData,
    dstX: number,
    dstY: number,
  ): { tag: 'ok' } | { tag: 'err'; val: CanvasError } {
    if (image.data.length !== 4 * image.width * image.height) {
      return err(
        'invalid-image-data',
        `data.length=${image.data.length} != 4 * ${image.width} * ${image.height}`,
      );
    }
    const dst = this.canvas._rawBuf();
    const dstW = this.canvas._rawWidth();
    const dstH = this.canvas._rawHeight();
    for (let sy = 0; sy < image.height; sy++) {
      const dy = dstY + sy;
      if (dy < 0 || dy >= dstH) continue;
      for (let sx = 0; sx < image.width; sx++) {
        const dx = dstX + sx;
        if (dx < 0 || dx >= dstW) continue;
        const si = (sy * image.width + sx) * 4;
        const di = (dy * dstW + dx) * 4;
        dst[di] = image.data[si] & 0xff;
        dst[di + 1] = image.data[si + 1] & 0xff;
        dst[di + 2] = image.data[si + 2] & 0xff;
        dst[di + 3] = image.data[si + 3] & 0xff;
      }
    }
    return okVoid();
  }

  drawImageCanvas(
    source: CanvasInstance,
    dstX: number,
    dstY: number,
  ): { tag: 'ok' } | { tag: 'err'; val: CanvasError } {
    // Only NodeCanvas is a valid source in this backend — a
    // cross-backend canvas would fail the internal-buffer probe.
    if (!(source instanceof NodeCanvas)) {
      return err('backend-error', 'drawImageCanvas: source is not a NodeCanvas');
    }
    const src = source._rawBuf();
    const srcW = source._rawWidth();
    const srcH = source._rawHeight();
    const dst = this.canvas._rawBuf();
    const dstW = this.canvas._rawWidth();
    const dstH = this.canvas._rawHeight();
    for (let sy = 0; sy < srcH; sy++) {
      const dy = dstY + sy;
      if (dy < 0 || dy >= dstH) continue;
      for (let sx = 0; sx < srcW; sx++) {
        const dx = dstX + sx;
        if (dx < 0 || dx >= dstW) continue;
        const si = (sy * srcW + sx) * 4;
        const di = (dy * dstW + dx) * 4;
        dst[di] = src[si];
        dst[di + 1] = src[si + 1];
        dst[di + 2] = src[si + 2];
        dst[di + 3] = src[si + 3];
      }
    }
    return okVoid();
  }
}

// -----------------------------------------------------------------------------
// Node Document — one singleton per process; createElement('canvas')
// mints fresh NodeCanvas instances.
// -----------------------------------------------------------------------------

class NodeDocument implements DocumentInstance {
  createElement(
    tag: string,
  ): { tag: 'ok'; val: CanvasInstance } | { tag: 'err'; val: CanvasError } {
    const t = tag.toLowerCase();
    if (t !== 'canvas') {
      return err('unsupported-tag', `v0.1 supports only "canvas" (got "${tag}")`);
    }
    return ok(new NodeCanvas());
  }
}

// -----------------------------------------------------------------------------
// Public entry — the object that satisfies the browser:canvas WIT.
// -----------------------------------------------------------------------------

let SHARED_DOCUMENT: NodeDocument | null = null;

/**
 * Build the impl object the generated `createImportBag` consumes.
 * The returned shape matches `Impls` from
 * `src/generated/browser-canvas.impl.d.ts` exactly.
 */
export function createNodeImpls(): Impls {
  const canvasImpl: BrowserCanvasCanvas = {
    Document: NodeDocument as unknown as Impls['browser:canvas/canvas@0.1.0']['Document'],
    Canvas: NodeCanvas as unknown as Impls['browser:canvas/canvas@0.1.0']['Canvas'],
    Context2d: NodeContext2D as unknown as Impls['browser:canvas/canvas@0.1.0']['Context2d'],
    getDocument: (): DocumentInstance => {
      if (SHARED_DOCUMENT === null) {
        SHARED_DOCUMENT = new NodeDocument();
      }
      return SHARED_DOCUMENT;
    },
  };
  const typesImpl: BrowserCanvasTypes = {};

  return {
    'browser:canvas/canvas@0.1.0': canvasImpl,
    'browser:canvas/types@0.1.0': typesImpl,
  };
}

// -----------------------------------------------------------------------------
// Minimal PNG encoder — uncompressed IDAT via a single deflate block.
// Used only by canvas.to-blob-png; not on any hot path.
// -----------------------------------------------------------------------------

function encodeUncompressedPng(
  width: number,
  height: number,
  rgba: Uint8ClampedArray,
): Uint8Array {
  const crc32 = makeCrc32Table();

  // Filter each scanline with filter-type 0 (None). Prepends a
  // single 0x00 byte per row.
  const rowBytes = width * 4;
  const filtered = new Uint8Array((rowBytes + 1) * height);
  for (let y = 0; y < height; y++) {
    filtered[y * (rowBytes + 1)] = 0;
    filtered.set(rgba.subarray(y * rowBytes, y * rowBytes + rowBytes), y * (rowBytes + 1) + 1);
  }

  // Deflate-store (uncompressed) framing: split into <=65535-byte
  // blocks, each with header BFINAL=last, BTYPE=00, LEN, ~LEN.
  const idatBlocks: number[] = [];
  // Add 2-byte zlib header: default compression, no dict.
  idatBlocks.push(0x78, 0x01);
  const total = filtered.length;
  let cursor = 0;
  while (cursor < total) {
    const chunk = Math.min(65535, total - cursor);
    const isLast = cursor + chunk >= total ? 1 : 0;
    idatBlocks.push(isLast, chunk & 0xff, (chunk >> 8) & 0xff);
    idatBlocks.push(~chunk & 0xff, (~chunk >> 8) & 0xff);
    for (let i = 0; i < chunk; i++) idatBlocks.push(filtered[cursor + i]);
    cursor += chunk;
  }
  // Append Adler-32 of the raw (unfiltered) filtered stream.
  const adler = adler32(filtered);
  idatBlocks.push((adler >>> 24) & 0xff, (adler >>> 16) & 0xff, (adler >>> 8) & 0xff, adler & 0xff);

  // Assemble PNG.
  const signature = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
  const ihdr = new Uint8Array(13);
  new DataView(ihdr.buffer).setUint32(0, width, false);
  new DataView(ihdr.buffer).setUint32(4, height, false);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // color type (RGBA)
  ihdr[10] = 0; // compression
  ihdr[11] = 0; // filter
  ihdr[12] = 0; // interlace
  const iend = new Uint8Array(0);

  const chunks = [
    ...signature,
    ...encodeChunk('IHDR', ihdr, crc32),
    ...encodeChunk('IDAT', new Uint8Array(idatBlocks), crc32),
    ...encodeChunk('IEND', iend, crc32),
  ];
  return new Uint8Array(chunks);
}

function encodeChunk(type: string, data: Uint8Array, crc32: Uint32Array): number[] {
  const out: number[] = [];
  const len = data.length;
  out.push((len >>> 24) & 0xff, (len >>> 16) & 0xff, (len >>> 8) & 0xff, len & 0xff);
  const typeBytes = [type.charCodeAt(0), type.charCodeAt(1), type.charCodeAt(2), type.charCodeAt(3)];
  out.push(...typeBytes);
  for (let i = 0; i < data.length; i++) out.push(data[i]);
  let crc = 0xffffffff;
  for (const b of typeBytes) crc = crc32[(crc ^ b) & 0xff] ^ (crc >>> 8);
  for (let i = 0; i < data.length; i++) crc = crc32[(crc ^ data[i]) & 0xff] ^ (crc >>> 8);
  crc ^= 0xffffffff;
  out.push((crc >>> 24) & 0xff, (crc >>> 16) & 0xff, (crc >>> 8) & 0xff, crc & 0xff);
  return out;
}

function makeCrc32Table(): Uint32Array {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[n] = c >>> 0;
  }
  return table;
}

function adler32(data: Uint8Array): number {
  let a = 1;
  let b = 0;
  for (let i = 0; i < data.length; i++) {
    a = (a + data[i]) % 65521;
    b = (b + a) % 65521;
  }
  return ((b << 16) | a) >>> 0;
}
