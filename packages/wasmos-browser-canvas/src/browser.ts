// Browser-side implementation of browser:canvas@0.1.0.
//
// Forwards each WIT call to real browser DOM. This backend is
// what a wasm component running under wasmos-browser (i.e., in a
// real browser tab or in Node with a full DOM available) gets.
//
// The Node polyfill (`./node.ts`) is the sibling backend for
// contexts where a real DOM isn't available.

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
// Browser Canvas — thin wrapper around a real HTMLCanvasElement.
// -----------------------------------------------------------------------------

class BrowserCanvasImpl implements CanvasInstance {
  constructor(private readonly el: HTMLCanvasElement) {}

  width(): number {
    return this.el.width;
  }

  setWidth(w: number): void {
    this.el.width = w;
  }

  height(): number {
    return this.el.height;
  }

  setHeight(h: number): void {
    this.el.height = h;
  }

  getContext2d(): { tag: 'ok'; val: Context2dInstance } | { tag: 'err'; val: CanvasError } {
    const ctx = this.el.getContext('2d');
    if (ctx === null) {
      return err('context-unavailable', 'HTMLCanvasElement.getContext("2d") returned null');
    }
    return ok(new BrowserContext2DImpl(ctx));
  }

  async toBlobPng(): Promise<{ tag: 'ok'; val: number[] } | { tag: 'err'; val: CanvasError }> {
    // The WIT contract is synchronous but the browser API is
    // async — return a Promise that the wasm-cm runtime resolves
    // via JSPI. Callers that don't have JSPI should use the Node
    // backend or use `toDataURL` if it grows into the WIT.
    return new Promise((resolve) => {
      this.el.toBlob(async (blob) => {
        if (blob === null) {
          resolve(err('backend-error', 'canvas.toBlob returned null'));
          return;
        }
        const buf = new Uint8Array(await blob.arrayBuffer());
        resolve(ok(Array.from(buf)));
      }, 'image/png');
    });
  }

  _rawEl(): HTMLCanvasElement {
    return this.el;
  }
}

// -----------------------------------------------------------------------------
// Browser Context2D — thin wrapper around a real
// CanvasRenderingContext2D.
// -----------------------------------------------------------------------------

class BrowserContext2DImpl implements Context2dInstance {
  constructor(private readonly ctx: CanvasRenderingContext2D) {}

  getImageData(
    region: Rect,
  ): { tag: 'ok'; val: WitImageData } | { tag: 'err'; val: CanvasError } {
    try {
      const raw = this.ctx.getImageData(region.x, region.y, region.width, region.height);
      return ok({
        data: Array.from(raw.data),
        width: raw.width,
        height: raw.height,
      });
    } catch (e) {
      return err('backend-error', `getImageData failed: ${(e as Error).message}`);
    }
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
    try {
      const clamped = new Uint8ClampedArray(image.data);
      const imgData = new ImageData(clamped, image.width, image.height);
      this.ctx.putImageData(imgData, dstX, dstY);
      return okVoid();
    } catch (e) {
      return err('backend-error', `putImageData failed: ${(e as Error).message}`);
    }
  }

  drawImageCanvas(
    source: CanvasInstance,
    dstX: number,
    dstY: number,
  ): { tag: 'ok' } | { tag: 'err'; val: CanvasError } {
    if (!(source instanceof BrowserCanvasImpl)) {
      return err('backend-error', 'drawImageCanvas: source is not a BrowserCanvasImpl');
    }
    try {
      this.ctx.drawImage(source._rawEl(), dstX, dstY);
      return okVoid();
    } catch (e) {
      return err('backend-error', `drawImage failed: ${(e as Error).message}`);
    }
  }
}

// -----------------------------------------------------------------------------
// Browser Document — wraps globalThis.document.
// -----------------------------------------------------------------------------

class BrowserDocumentImpl implements DocumentInstance {
  createElement(
    tag: string,
  ): { tag: 'ok'; val: CanvasInstance } | { tag: 'err'; val: CanvasError } {
    const t = tag.toLowerCase();
    if (t !== 'canvas') {
      return err('unsupported-tag', `v0.1 supports only "canvas" (got "${tag}")`);
    }
    try {
      const el = document.createElement('canvas');
      return ok(new BrowserCanvasImpl(el));
    } catch (e) {
      return err('backend-error', `document.createElement failed: ${(e as Error).message}`);
    }
  }
}

// -----------------------------------------------------------------------------
// Public entry.
// -----------------------------------------------------------------------------

let SHARED_DOCUMENT: BrowserDocumentImpl | null = null;

/**
 * Build the impl object the generated `createImportBag` consumes.
 * The returned shape matches `Impls` from the generated types.
 */
export function createBrowserImpls(): Impls {
  const canvasImpl: BrowserCanvasCanvas = {
    Document: BrowserDocumentImpl as unknown as Impls['browser:canvas/canvas@0.1.0']['Document'],
    Canvas: BrowserCanvasImpl as unknown as Impls['browser:canvas/canvas@0.1.0']['Canvas'],
    Context2d:
      BrowserContext2DImpl as unknown as Impls['browser:canvas/canvas@0.1.0']['Context2d'],
    getDocument: (): DocumentInstance => {
      if (SHARED_DOCUMENT === null) {
        SHARED_DOCUMENT = new BrowserDocumentImpl();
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
