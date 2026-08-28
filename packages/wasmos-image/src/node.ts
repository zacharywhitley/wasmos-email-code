// Node-side implementation of wasmos:image@0.1.0 using sharp
// (libvips native binary).
//
// # Design
//
// Each `ImageInstance` wraps a `sharp.Sharp` pipeline object plus
// its rasterized metadata (width / height / channels / dtype /
// layout). `resize` / `convert` chain new stages onto the
// pipeline and return a new instance backed by a fresh Sharp
// pipeline; `raw-bytes` and `to-tensor` materialize the pixels.
//
// sharp is pipeline-based — each operation is lazy until the
// underlying data is requested via `.raw().toBuffer()` or similar.
// That matches the WIT's "cheap resource, materialize on demand"
// contract cleanly.
//
// # Format mapping
//
// - `pixel-layout` ↔ sharp's channel + colourspace fields:
//     rgb  → sharp `rgb`,  3 channels
//     rgba → sharp `srgb`, 4 channels (with alpha)
//     bgr  → sharp `rgb` + `.toColorspace('bgr')` (v0.1: swap
//                              channels in JS if sharp doesn't
//                              expose direct bgr output — usually
//                              faster to swap during to-tensor)
//     gray → sharp `grey`, 1 channel
//
// - `pixel-dtype` → sharp's raw output type. sharp always emits
//   `uint8` for raw pixels; `uint16` and `float32` are v0.2+
//   growth (need `.raw({ depth: 'ushort' })` etc.).

import type {
  Filter,
  ImageError,
  ImageFormat,
  ImageInstance,
  Impls,
  Normalization,
  PixelDtype,
  PixelLayout,
  TensorLayout,
  TensorPayload,
  TensorSpec,
  WasmosImageImage,
  WasmosImageTypes,
} from './generated/wasmos-image.impl.d.ts';

// Runtime import of sharp — avoids top-level dependency check when
// this file is imported into a browser bundle.
type SharpModule = typeof import('sharp');
let sharpMod: SharpModule | null = null;
async function loadSharp(): Promise<SharpModule> {
  if (sharpMod !== null) return sharpMod;
  sharpMod = (await import('sharp')).default as unknown as SharpModule;
  return sharpMod;
}

// -----------------------------------------------------------------------------
// Result helpers.
// -----------------------------------------------------------------------------

function ok<T>(val: T): { tag: 'ok'; val: T } {
  return { tag: 'ok', val };
}

function err(kind: ImageError['tag'], detail: string): { tag: 'err'; val: ImageError } {
  return { tag: 'err', val: { tag: kind, val: detail } as ImageError };
}

// -----------------------------------------------------------------------------
// Sharp / filter translation.
// -----------------------------------------------------------------------------

function filterToKernel(f: Filter): 'nearest' | 'cubic' | 'mitchell' | 'lanczos2' | 'lanczos3' {
  switch (f) {
    case 'nearest':
      return 'nearest';
    case 'linear':
      return 'mitchell'; // Sharp's closest "smooth, general-purpose" kernel
    case 'cubic':
      return 'cubic';
    case 'lanczos':
      return 'lanczos3';
  }
}

function channelCountFor(l: PixelLayout): number {
  switch (l) {
    case 'gray':
      return 1;
    case 'rgb':
    case 'bgr':
      return 3;
    case 'rgba':
    case 'bgra':
      return 4;
  }
}

// -----------------------------------------------------------------------------
// NodeImage — the runtime representation of a decoded image.
//
// Holds the raw pixel buffer + metadata, produced by materializing
// a sharp pipeline. Subsequent resize / convert / raw-bytes /
// to-tensor calls re-materialize from the buffer via a fresh sharp
// pipeline (sharp accepts raw pixel buffers via `sharp(buffer, {
// raw: { width, height, channels } })`).
// -----------------------------------------------------------------------------

class NodeImage implements ImageInstance {
  constructor(
    private readonly buf: Buffer,
    private readonly w: number,
    private readonly h: number,
    private readonly c: number,
    private readonly l: PixelLayout,
  ) {}

  width(): number {
    return this.w;
  }
  height(): number {
    return this.h;
  }
  channels(): number {
    return this.c;
  }
  layout(): PixelLayout {
    return this.l;
  }
  dtype(): PixelDtype {
    // v0.1: sharp always produces uint8 for raw output. uint16 /
    // float32 land in v0.2 (needs `.raw({ depth: 'ushort' })` and
    // `float` variants respectively).
    return 'uint8';
  }

  async resize(
    w: number,
    h: number,
    f: Filter,
  ): Promise<{ tag: 'ok'; val: ImageInstance } | { tag: 'err'; val: ImageError }> {
    if (w === 0 || h === 0) {
      return err('invalid-spec', `resize target ${w}x${h} contains zero dimension`);
    }
    try {
      const sharp = await loadSharp();
      const out = await sharp(this.buf, {
        raw: { width: this.w, height: this.h, channels: this.c as 1 | 2 | 3 | 4 },
      })
        .resize(w, h, { kernel: filterToKernel(f), fit: 'fill' })
        .raw()
        .toBuffer();
      return ok(new NodeImage(out, w, h, this.c, this.l));
    } catch (e) {
      return err('backend-error', `sharp resize failed: ${(e as Error).message}`);
    }
  }

  async convert(
    target: PixelLayout,
  ): Promise<{ tag: 'ok'; val: ImageInstance } | { tag: 'err'; val: ImageError }> {
    const targetC = channelCountFor(target);
    try {
      const sharp = await loadSharp();
      let pipeline = sharp(this.buf, {
        raw: { width: this.w, height: this.h, channels: this.c as 1 | 2 | 3 | 4 },
      });

      // Handle grayscale ↔ multi-channel first.
      if (target === 'gray') {
        pipeline = pipeline.grayscale();
      } else {
        if (this.l === 'gray') {
          // Grey → colour: sharp lacks a direct "replicate gray to
          // rgb" op. Extract raw and expand manually.
          const gray = await pipeline.raw().toBuffer();
          const expanded = expandGrayToRgb(gray, this.w, this.h, targetC);
          const finalBuf = target === 'bgr' || target === 'bgra'
            ? swapRedBlue(expanded, targetC)
            : expanded;
          return ok(new NodeImage(finalBuf, this.w, this.h, targetC, target));
        }
        // Adjust alpha channel presence via ensureAlpha / removeAlpha.
        if ((target === 'rgba' || target === 'bgra') && this.c === 3) {
          pipeline = pipeline.ensureAlpha();
        } else if ((target === 'rgb' || target === 'bgr') && this.c === 4) {
          pipeline = pipeline.removeAlpha();
        }
      }

      let out = await pipeline.raw().toBuffer();
      // Swap red/blue if the target is bgr/bgra and source is
      // rgb/rgba (sharp is always internally rgb-ordered).
      const sourceIsRgbish = this.l === 'rgb' || this.l === 'rgba';
      const targetIsBgrish = target === 'bgr' || target === 'bgra';
      if (sourceIsRgbish && targetIsBgrish) {
        out = swapRedBlue(out, targetC);
      }
      const sourceIsBgrish = this.l === 'bgr' || this.l === 'bgra';
      const targetIsRgbish = target === 'rgb' || target === 'rgba';
      if (sourceIsBgrish && targetIsRgbish) {
        out = swapRedBlue(out, targetC);
      }
      return ok(new NodeImage(out, this.w, this.h, targetC, target));
    } catch (e) {
      return err('backend-error', `sharp convert failed: ${(e as Error).message}`);
    }
  }

  async rawBytes(): Promise<{ tag: 'ok'; val: number[] } | { tag: 'err'; val: ImageError }> {
    return ok(Array.from(this.buf));
  }

  async toTensor(
    spec: TensorSpec,
  ): Promise<{ tag: 'ok'; val: TensorPayload } | { tag: 'err'; val: ImageError }> {
    // Validate spec.
    const targetC = channelCountFor(spec.targetLayout);
    if (spec.normalization.mean.length !== targetC) {
      return err(
        'invalid-spec',
        `mean.length=${spec.normalization.mean.length} but target-layout has ${targetC} channels`,
      );
    }
    if (spec.normalization.std.length !== targetC) {
      return err(
        'invalid-spec',
        `std.length=${spec.normalization.std.length} but target-layout has ${targetC} channels`,
      );
    }

    // Resize (if requested) then convert-layout.
    let image: NodeImage = this;
    if (spec.resize) {
      const [w, h, f] = spec.resize;
      const r = await image.resize(w, h, f);
      if (r.tag === 'err') return r;
      image = r.val as NodeImage;
    }
    if (image.l !== spec.targetLayout) {
      const c = await image.convert(spec.targetLayout);
      if (c.tag === 'err') return c;
      image = c.val as NodeImage;
    }

    const { w, h, c } = { w: image.w, h: image.h, c: image.c };
    const src = image.buf;
    const numPixels = w * h;
    const numValues = numPixels * c;

    // Normalize + reshape in one pass. Two layout modes:
    //   nhwc: index = (y * w + x) * c + ch
    //   nchw: index = ch * numPixels + (y * w + x)
    // Source pixels are always nhwc-ordered (interleaved), matching
    // sharp's raw output.
    const scale = spec.normalization.applyUint8Scale ? 1 / 255 : 1;
    const means = spec.normalization.mean;
    const stds = spec.normalization.std;

    // Precompute normalized pixel array as float32; dtype
    // conversion happens after.
    const normalized = new Float32Array(numValues);
    if (spec.tensorLayout === 'nhwc') {
      for (let i = 0; i < numValues; i++) {
        const ch = i % c;
        normalized[i] = (src[i] * scale - means[ch]) / stds[ch];
      }
    } else {
      // nchw — transpose while normalizing.
      for (let px = 0; px < numPixels; px++) {
        for (let ch = 0; ch < c; ch++) {
          const srcIdx = px * c + ch;
          const dstIdx = ch * numPixels + px;
          normalized[dstIdx] = (src[srcIdx] * scale - means[ch]) / stds[ch];
        }
      }
    }

    // Convert to output dtype.
    return convertDtype(normalized, spec.outputDtype);
  }
}

// -----------------------------------------------------------------------------
// Decode entry point.
// -----------------------------------------------------------------------------

async function decode(
  bytes: number[],
  format: ImageFormat,
): Promise<{ tag: 'ok'; val: ImageInstance } | { tag: 'err'; val: ImageError }> {
  try {
    const sharp = await loadSharp();
    // sharp auto-detects format from the input buffer's magic
    // bytes. `format` is currently advisory — if the caller
    // specified a specific format and the bytes don't match,
    // sharp will still decode via sniffing. Strict format check
    // is a v0.2+ growth item.
    const buf = Buffer.from(bytes);
    if (format !== 'auto') {
      // Advisory: log a mismatch note if the detected format
      // differs. Doesn't change behavior in v0.1.
    }
    const meta = await sharp(buf).metadata();
    if (!meta.width || !meta.height) {
      return err('invalid-image', 'decoded image has zero dimensions');
    }
    // Decode to raw rgb8 by default. Callers that need alpha
    // preserve it via `.convert('rgba')` after decode.
    const raw = await sharp(buf).ensureAlpha().raw().toBuffer();
    return ok(new NodeImage(raw, meta.width, meta.height, 4, 'rgba'));
  } catch (e) {
    return err('decode-failed', `sharp decode failed: ${(e as Error).message}`);
  }
}

// -----------------------------------------------------------------------------
// Helpers.
// -----------------------------------------------------------------------------

function expandGrayToRgb(gray: Buffer, w: number, h: number, targetC: number): Buffer {
  const out = Buffer.alloc(w * h * targetC);
  for (let i = 0; i < w * h; i++) {
    const g = gray[i];
    out[i * targetC] = g;
    out[i * targetC + 1] = g;
    out[i * targetC + 2] = g;
    if (targetC === 4) out[i * targetC + 3] = 255;
  }
  return out;
}

function swapRedBlue(buf: Buffer, channels: number): Buffer {
  // In-place swap of channels 0 and 2 (red ↔ blue) for every pixel.
  // Assumes rgb or rgba layout on input; produces bgr / bgra.
  const out = Buffer.from(buf);
  const numPixels = out.length / channels;
  for (let i = 0; i < numPixels; i++) {
    const idx = i * channels;
    const tmp = out[idx];
    out[idx] = out[idx + 2];
    out[idx + 2] = tmp;
  }
  return out;
}

function convertDtype(
  normalized: Float32Array,
  dtype: PixelDtype,
): { tag: 'ok'; val: TensorPayload } | { tag: 'err'; val: ImageError } {
  switch (dtype) {
    case 'float32':
      return ok({ tag: 'float32', val: Array.from(normalized) });
    case 'uint8': {
      const out = new Uint8Array(normalized.length);
      for (let i = 0; i < normalized.length; i++) {
        const v = Math.round(normalized[i]);
        out[i] = v < 0 ? 0 : v > 255 ? 255 : v;
      }
      return ok({ tag: 'uint8', val: Array.from(out) });
    }
    case 'uint16':
      // No `uint16` arm in tensor-payload — surface as unsupported
      // rather than silently mapping to int32.
      return err('unsupported', 'output-dtype=uint16 has no tensor-payload arm');
  }
}

// -----------------------------------------------------------------------------
// Public entry.
// -----------------------------------------------------------------------------

export function createNodeImpls(): Impls {
  const imageImpl: WasmosImageImage = {
    Image: NodeImage as unknown as Impls['wasmos:image/image@0.1.0']['Image'],
    decode: decode as unknown as WasmosImageImage['decode'],
  };
  const typesImpl: WasmosImageTypes = {};
  return {
    'wasmos:image/image@0.1.0': imageImpl,
    'wasmos:image/types@0.1.0': typesImpl,
  };
}
