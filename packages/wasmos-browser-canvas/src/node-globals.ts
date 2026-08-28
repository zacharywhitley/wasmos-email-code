// Node-side globalThis DOM shim.
//
// Emscripten-compiled wasm modules like `@mediapipe/tasks-vision`
// access browser DOM globals at load / initialization time — they
// don't go through WIT imports for this. To run them in Node, we
// have to install `document`, `HTMLCanvasElement`, `ImageData`,
// etc. on `globalThis` BEFORE the module loads.
//
// This file provides the smallest shim sufficient to satisfy the
// probes MediaPipe (and similar Emscripten wasm) does at boot.
// It's decoupled from the WIT-level implementation in `./node.ts`
// — the two exist for different reasons:
//
//   * `./node.ts` implements the browser:canvas WIT for wasm
//     COMPONENTS that import it explicitly.
//   * `./node-globals.ts` (this file) installs plain JS globals for
//     Emscripten wasm MODULES that assume `document` exists.
//
// # Usage
//
//   import { installBrowserDomShim } from '@tegmentum/wasmos-browser-canvas/node-globals';
//   installBrowserDomShim();  // MUST be called BEFORE `import '@mediapipe/tasks-vision'`
//
// # Scope
//
// Enough to satisfy MediaPipe's boot probes. NOT a full DOM
// polyfill (that's JSDOM's job). Callers whose Emscripten wasm
// module needs more DOM should either extend this shim or use
// JSDOM.
//
// # Isolation
//
// The shim writes to `globalThis` and cannot be undone cleanly
// (installing it is a one-way operation for the current process).
// If the shim would clobber an existing `document`, we bail out —
// that's a signal the environment already has a proper DOM
// (browser, or JSDOM was set up first).

/**
 * Install the minimal browser-DOM shim on `globalThis`. Idempotent
 * — calling twice is a no-op. Refuses to clobber an existing
 * `document` (returns `false` and leaves globalThis unchanged).
 *
 * @returns `true` on install, `false` if a `document` already
 *          existed and the shim was declined.
 */
export function installBrowserDomShim(): boolean {
  const g = globalThis as unknown as Record<string, unknown>;
  if (g.__wasmosBrowserCanvasShimInstalled) return true;
  if (typeof g.document !== 'undefined' && g.document !== null) {
    return false;
  }

  g.HTMLCanvasElement = ShimCanvas as unknown as typeof HTMLCanvasElement;
  g.OffscreenCanvas = ShimCanvas as unknown as typeof OffscreenCanvas;
  g.ImageData = ShimImageData as unknown as typeof ImageData;
  g.CanvasRenderingContext2D = ShimContext2D as unknown as typeof CanvasRenderingContext2D;
  g.OffscreenCanvasRenderingContext2D =
    ShimContext2D as unknown as typeof OffscreenCanvasRenderingContext2D;
  g.document = new ShimDocument() as unknown as Document;
  g.__wasmosBrowserCanvasShimInstalled = true;
  return true;
}

// -----------------------------------------------------------------------------
// Shim classes.
//
// Layout mirrors the WHATWG spec surface just enough for Emscripten
// wasm modules to boot. Each class inherits from a base with the
// right property names + basic behaviors.
// -----------------------------------------------------------------------------

class ShimImageData {
  readonly data: Uint8ClampedArray;
  readonly width: number;
  readonly height: number;
  readonly colorSpace: 'srgb' = 'srgb';

  constructor(
    dataOrWidth: Uint8ClampedArray | number,
    widthOrHeight: number,
    height?: number,
  ) {
    if (typeof dataOrWidth === 'number') {
      const w = dataOrWidth;
      const h = widthOrHeight;
      this.width = w;
      this.height = h;
      this.data = new Uint8ClampedArray(w * h * 4);
    } else {
      this.data = dataOrWidth;
      this.width = widthOrHeight;
      this.height =
        typeof height === 'number'
          ? height
          : Math.max(1, Math.floor(this.data.length / 4 / widthOrHeight));
    }
  }
}

class ShimContext2D {
  fillStyle: string = '#000000';
  strokeStyle: string = '#000000';
  lineWidth: number = 1;
  font: string = '10px sans-serif';
  textAlign: string = 'start';
  textBaseline: string = 'alphabetic';
  globalAlpha: number = 1;
  globalCompositeOperation: string = 'source-over';

  constructor(readonly canvas: ShimCanvas) {}

  // Path / state ops — all no-op. MediaPipe probes for their
  // existence, not for correctness.
  save(): void {}
  restore(): void {}
  beginPath(): void {}
  closePath(): void {}
  moveTo(_x: number, _y: number): void {}
  lineTo(_x: number, _y: number): void {}
  rect(_x: number, _y: number, _w: number, _h: number): void {}
  arc(): void {}
  bezierCurveTo(): void {}
  quadraticCurveTo(): void {}
  stroke(): void {}
  fill(): void {}
  clip(): void {}
  clearRect(_x: number, _y: number, _w: number, _h: number): void {
    // Clear the entire backing buffer if a full-canvas clear.
    if (_x === 0 && _y === 0 && _w >= this.canvas.width && _h >= this.canvas.height) {
      this.canvas._buf.fill(0);
    }
  }
  fillRect(): void {}
  strokeRect(): void {}
  fillText(): void {}
  strokeText(): void {}
  measureText(text: string): { width: number } {
    // Rough approximation — 6px per character. Enough to satisfy a
    // probe; nowhere near real font metrics.
    return { width: text.length * 6 };
  }

  // Transforms — no-op.
  translate(): void {}
  rotate(): void {}
  scale(): void {}
  transform(): void {}
  setTransform(): void {}
  resetTransform(): void {}

  // The three MediaPipe probes actually cares about at boot:
  getImageData(x: number, y: number, w: number, h: number): ShimImageData {
    const out = new ShimImageData(w, h);
    const srcW = this.canvas.width;
    const srcH = this.canvas.height;
    const src = this.canvas._buf;
    for (let dy = 0; dy < h; dy++) {
      const sy = y + dy;
      if (sy < 0 || sy >= srcH) continue;
      for (let dx = 0; dx < w; dx++) {
        const sx = x + dx;
        if (sx < 0 || sx >= srcW) continue;
        const si = (sy * srcW + sx) * 4;
        const di = (dy * w + dx) * 4;
        out.data[di] = src[si];
        out.data[di + 1] = src[si + 1];
        out.data[di + 2] = src[si + 2];
        out.data[di + 3] = src[si + 3];
      }
    }
    return out;
  }

  putImageData(imageData: ShimImageData, dstX: number, dstY: number): void {
    const dst = this.canvas._buf;
    const dstW = this.canvas.width;
    const dstH = this.canvas.height;
    for (let sy = 0; sy < imageData.height; sy++) {
      const dy = dstY + sy;
      if (dy < 0 || dy >= dstH) continue;
      for (let sx = 0; sx < imageData.width; sx++) {
        const dx = dstX + sx;
        if (dx < 0 || dx >= dstW) continue;
        const si = (sy * imageData.width + sx) * 4;
        const di = (dy * dstW + dx) * 4;
        dst[di] = imageData.data[si];
        dst[di + 1] = imageData.data[si + 1];
        dst[di + 2] = imageData.data[si + 2];
        dst[di + 3] = imageData.data[si + 3];
      }
    }
  }

  drawImage(_source: unknown, _dx: number, _dy: number, ..._rest: number[]): void {
    // MediaPipe uses drawImage to pull pixels from an input into
    // its internal canvas. A no-op is not great for CORRECTNESS
    // but is fine for BOOT — MediaPipe's own inference wasm reads
    // from getImageData afterward, which returns whatever's in the
    // buffer.
  }

  createImageData(w: number, h: number): ShimImageData {
    return new ShimImageData(w, h);
  }
}

class ShimCanvas {
  private _width = 300;
  private _height = 150;
  _buf: Uint8ClampedArray = new Uint8ClampedArray(300 * 150 * 4);
  private _ctx: ShimContext2D | null = null;
  style: Record<string, string> = {};
  className: string = '';
  id: string = '';

  get width(): number {
    return this._width;
  }
  set width(w: number) {
    this._width = Math.max(0, Math.floor(w));
    this._buf = new Uint8ClampedArray(this._width * this._height * 4);
    this._ctx = null;
  }

  get height(): number {
    return this._height;
  }
  set height(h: number) {
    this._height = Math.max(0, Math.floor(h));
    this._buf = new Uint8ClampedArray(this._width * this._height * 4);
    this._ctx = null;
  }

  getContext(kind: string, _options?: unknown): ShimContext2D | null {
    if (kind !== '2d') return null;
    if (this._ctx === null) this._ctx = new ShimContext2D(this);
    return this._ctx;
  }

  toDataURL(_type?: string, _quality?: number): string {
    // Minimum-viable — return a "data:," URL with empty payload.
    // MediaPipe doesn't rely on this at boot; if it does, the
    // caller should extend.
    return 'data:,';
  }

  toBlob(callback: (blob: unknown | null) => void, _type?: string): void {
    // No real Blob available in Node without polyfill; hand back
    // an object that quacks like Blob for probes.
    setImmediate(() => callback({ size: 0, type: 'image/png' }));
  }

  // DOM tree ops — no-op stubs.
  addEventListener(): void {}
  removeEventListener(): void {}
  dispatchEvent(): boolean {
    return true;
  }
  getBoundingClientRect(): { x: number; y: number; width: number; height: number } {
    return { x: 0, y: 0, width: this._width, height: this._height };
  }
}

class ShimDocument {
  documentElement: unknown;
  body: unknown;
  head: unknown;

  constructor() {
    // Emscripten sometimes probes documentElement / body — hand
    // back stub objects with the properties it looks at.
    const stubEl = { style: {}, appendChild: () => {}, removeChild: () => {} };
    this.documentElement = stubEl;
    this.body = stubEl;
    this.head = stubEl;
  }

  createElement(tag: string): unknown {
    const t = tag.toLowerCase();
    if (t === 'canvas') return new ShimCanvas();
    // Return a generic element stub for anything else — MediaPipe
    // creates <video> / <img> probes at boot but doesn't
    // actually attach media in Node without extra work anyway.
    return {
      tagName: t.toUpperCase(),
      style: {},
      addEventListener: () => {},
      removeEventListener: () => {},
      appendChild: () => {},
      removeChild: () => {},
      setAttribute: () => {},
      getAttribute: () => null,
    };
  }

  createElementNS(_ns: string, tag: string): unknown {
    return this.createElement(tag);
  }

  querySelector(_sel: string): unknown {
    return null;
  }

  querySelectorAll(_sel: string): unknown[] {
    return [];
  }

  getElementById(_id: string): unknown {
    return null;
  }

  addEventListener(): void {}
  removeEventListener(): void {}
}
