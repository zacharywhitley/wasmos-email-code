//! `wasmos-image-host` — native wasmtime satisfier for
//! `wasmos:image@0.1.0`.
//!
//! Backends the WIT surface with the pure-Rust `image` crate. Ships
//! next to `wasmos-artifact-service-host` in the wasmos crate tree
//! and follows the same "native embedders register via `add_to_linker`"
//! shape.
//!
//! ## Registration
//!
//! ```ignore
//! use wasmos_image_host::{add_to_linker, HostImageCtx};
//!
//! // In HostState, expose &mut HostImageCtx via a getter.
//! //
//! // Then on the wasmtime Linker:
//! add_to_linker::<HostState>(linker, |hs| hs.image_ctx_mut())?;
//! ```
//!
//! ## Scope: v0.1.0
//!
//! Every method on the WIT `image` resource is wired: `decode`,
//! `width`/`height`/`channels`/`layout`/`dtype`, `resize`, `convert`,
//! `raw-bytes`, `to-tensor`. No streaming, no encode-back, no
//! animation / multi-frame, no EXIF — those stay v0.2+ growth items
//! (matching the WIT header's growth surface note).

use anyhow::Result;
use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

wasmtime::component::bindgen!({
    path: "../../wit/deps/wasmos-image",
    world: "wasmos-image",
    with: {
        "wasmos:image/image.image": ImageRes,
    },
});

pub use wasmos::image::types::{
    Filter, ImageError, ImageFormat, Normalization, PixelDtype, PixelLayout, TensorLayout,
    TensorPayload, TensorSpec,
};

/// Host-side representation of a decoded image. Holds the pixel
/// buffer, dimensions, layout, and dtype so the resource methods can
/// answer metadata queries without redecoding.
///
/// The buffer is always packed in the image's current `layout` /
/// `dtype` — one plane per pixel, no strides, no padding.
#[derive(Clone)]
pub struct ImageRes {
    width: u32,
    height: u32,
    layout: PixelLayout,
    dtype: PixelDtype,
    /// Packed pixel data: `width * height * channels * dtype-bytes`
    /// bytes, row-major.
    bytes: Vec<u8>,
}

impl ImageRes {
    fn channels(&self) -> u32 {
        channels_of(self.layout)
    }
}

fn channels_of(layout: PixelLayout) -> u32 {
    match layout {
        PixelLayout::Rgb | PixelLayout::Bgr => 3,
        PixelLayout::Rgba | PixelLayout::Bgra => 4,
        PixelLayout::Gray => 1,
    }
}

fn dtype_bytes(dtype: PixelDtype) -> u32 {
    match dtype {
        PixelDtype::Uint8 => 1,
        PixelDtype::Uint16 => 2,
        PixelDtype::Float32 => 4,
    }
}

/// Host context — owns the resource table.
///
/// Embedders typically hold this on their host-state struct and
/// hand back `&mut HostImageCtx` from the accessor closure passed
/// to [`add_to_linker`].
pub struct HostImageCtx {
    table: ResourceTable,
}

impl Default for HostImageCtx {
    fn default() -> Self {
        Self::new()
    }
}

impl HostImageCtx {
    pub fn new() -> Self {
        Self {
            table: ResourceTable::new(),
        }
    }

    pub fn table_mut(&mut self) -> &mut ResourceTable {
        &mut self.table
    }
}

struct HostImageData;

impl HasData for HostImageData {
    type Data<'a> = &'a mut HostImageCtx;
}

/// Register the wasmos:image interface on a wasmtime Linker.
///
/// `get` extracts a `&mut HostImageCtx` from the host state; wire
/// it up to whichever field on `T` owns the context.
pub fn add_to_linker<T>(
    linker: &mut Linker<T>,
    get: fn(&mut T) -> &mut HostImageCtx,
) -> Result<()>
where
    T: 'static + Send,
{
    WasmosImage::add_to_linker::<T, HostImageData>(linker, get)?;
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────
// Host trait impls
// ─────────────────────────────────────────────────────────────────────

impl wasmos::image::types::Host for HostImageCtx {}

impl wasmos::image::image::Host for HostImageCtx {
    fn decode(
        &mut self,
        bytes: Vec<u8>,
        format: ImageFormat,
    ) -> Result<Resource<ImageRes>, ImageError> {
        let decoded = backend::decode(&bytes, format)?;
        self.table
            .push(decoded)
            .map_err(|e| ImageError::BackendError(format!("resource push: {e}")))
    }
}

impl wasmos::image::image::HostImage for HostImageCtx {
    fn width(&mut self, h: Resource<ImageRes>) -> u32 {
        self.table.get(&h).map(|i| i.width).unwrap_or(0)
    }

    fn height(&mut self, h: Resource<ImageRes>) -> u32 {
        self.table.get(&h).map(|i| i.height).unwrap_or(0)
    }

    fn channels(&mut self, h: Resource<ImageRes>) -> u32 {
        self.table.get(&h).map(|i| i.channels()).unwrap_or(0)
    }

    fn layout(&mut self, h: Resource<ImageRes>) -> PixelLayout {
        self.table
            .get(&h)
            .map(|i| i.layout)
            .unwrap_or(PixelLayout::Rgba)
    }

    fn dtype(&mut self, h: Resource<ImageRes>) -> PixelDtype {
        self.table
            .get(&h)
            .map(|i| i.dtype)
            .unwrap_or(PixelDtype::Uint8)
    }

    fn resize(
        &mut self,
        h: Resource<ImageRes>,
        w: u32,
        new_h: u32,
        filter: Filter,
    ) -> Result<Resource<ImageRes>, ImageError> {
        let src = self
            .table
            .get(&h)
            .map_err(|e| ImageError::BackendError(format!("resource get: {e}")))?
            .clone();
        let resized = backend::resize(&src, w, new_h, filter)?;
        self.table
            .push(resized)
            .map_err(|e| ImageError::BackendError(format!("resource push: {e}")))
    }

    fn convert(
        &mut self,
        h: Resource<ImageRes>,
        target: PixelLayout,
    ) -> Result<Resource<ImageRes>, ImageError> {
        let src = self
            .table
            .get(&h)
            .map_err(|e| ImageError::BackendError(format!("resource get: {e}")))?
            .clone();
        let converted = backend::convert(&src, target)?;
        self.table
            .push(converted)
            .map_err(|e| ImageError::BackendError(format!("resource push: {e}")))
    }

    fn raw_bytes(&mut self, h: Resource<ImageRes>) -> Result<Vec<u8>, ImageError> {
        let img = self
            .table
            .get(&h)
            .map_err(|e| ImageError::BackendError(format!("resource get: {e}")))?;
        Ok(img.bytes.clone())
    }

    fn to_tensor(
        &mut self,
        h: Resource<ImageRes>,
        spec: TensorSpec,
    ) -> Result<TensorPayload, ImageError> {
        let src = self
            .table
            .get(&h)
            .map_err(|e| ImageError::BackendError(format!("resource get: {e}")))?
            .clone();
        backend::to_tensor(&src, spec)
    }

    fn drop(&mut self, h: Resource<ImageRes>) -> wasmtime::Result<()> {
        self.table
            .delete(h)
            .map(|_| ())
            .map_err(|e| wasmtime::Error::msg(format!("image resource drop: {e}")))
    }
}

// ─────────────────────────────────────────────────────────────────────
// Backend selector
// ─────────────────────────────────────────────────────────────────────
//
// v0.1 ships two backends:
//   * `image` crate (default) — pure-Rust, no system dep. See the
//     four `*_impl` fns below.
//   * `libvips` FFI (behind the `libvips` feature) — pixel-parity
//     with the sharp/JS side of wasmos:image; system-dep on libvips 8.
//     v0.1 scaffold: every op returns Unsupported. See
//     Cargo.toml [features].libvips for the rationale.
//
// The selector fires at compile time — enabling `libvips` swaps the
// default backend wholesale (no per-call routing). A future dual-mode
// escape hatch could add a runtime spec field on TensorSpec, but v0.1
// keeps it feature-gated.

#[cfg(feature = "libvips")]
mod libvips_backend {
    //! Libvips backend — active under `--features libvips`.
    //!
    //! Uses the `libvips` 2.3 safe bindings (system dep on libvips 8.x
    //! at link time). Decode via `VipsImage::new_from_buffer` with
    //! format autodetect; resize via `thumbnail_image_with_opts` +
    //! `resize` for the specific-dim case; pixel readback via
    //! `image_write_to_memory` for the normalization/layout stage
    //! (which stays pure Rust because libvips's linear/cast ops don't
    //! quite match "per-channel mean+std into f32 NCHW/NHWC").
    //!
    //! Threading: libvips maintains its own thread-pool internally;
    //! VipsApp init happens once via OnceLock. No per-op mutex.

    use super::*;
    use libvips::{ops as vops, VipsApp, VipsImage};
    use std::sync::OnceLock;

    fn app() -> Result<&'static VipsApp, ImageError> {
        static APP: OnceLock<Result<VipsApp, String>> = OnceLock::new();
        let r = APP.get_or_init(|| {
            VipsApp::default("wasmos-image-host").map_err(|e| format!("vips init: {e:?}"))
        });
        r.as_ref().map_err(|s| ImageError::BackendError(s.clone()))
    }

    fn map_err<T>(r: libvips::Result<T>, ctx: &str) -> Result<T, ImageError> {
        r.map_err(|e| ImageError::BackendError(format!("{ctx}: {e:?}")))
    }

    fn to_res(img: &VipsImage, layout: PixelLayout) -> Result<ImageRes, ImageError> {
        // libvips 2.3's `image_write_to_memory` returns Vec<u8>
        // directly (infallible in-place); pixel readback via the
        // raw memory buffer is packed row-major, no strides.
        let bytes = img.image_write_to_memory();
        let width = img.get_width() as u32;
        let height = img.get_height() as u32;
        Ok(ImageRes {
            width,
            height,
            layout,
            dtype: PixelDtype::Uint8,
            bytes,
        })
    }

    pub fn decode(bytes: &[u8], _format: ImageFormat) -> Result<ImageRes, ImageError> {
        let _ = app()?;
        // Autodetect format — libvips sniffs magic bytes. The
        // explicit ImageFormat arm is ignored (libvips handles all
        // v0.1 formats via magic; passing a format hint via
        // option_str is possible but adds no value here).
        let img = map_err(
            VipsImage::new_from_buffer(bytes, ""),
            "new_from_buffer",
        )?;
        // Ensure sRGB colorspace (libvips may load as any interp);
        // then cast to uchar so downstream tensor extraction sees
        // uint8 pixels.
        let srgb = map_err(
            vops::colourspace(&img, vops::Interpretation::Srgb),
            "colourspace(sRGB)",
        )?;
        let uchar = map_err(
            vops::cast(&srgb, vops::BandFormat::Uchar),
            "cast(Uchar)",
        )?;
        // libvips gives us either 3 or 4 bands depending on source
        // alpha; project to RGB (drop alpha).
        let bands = uchar.get_bands();
        let rgb = if bands >= 3 {
            map_err(
                vops::extract_band_with_opts(
                    &uchar,
                    0,
                    &vops::ExtractBandOptions { n: 3 },
                ),
                "extract_band(RGB)",
            )?
        } else {
            uchar
        };
        to_res(&rgb, PixelLayout::Rgb)
    }

    pub fn resize(src: &ImageRes, w: u32, h: u32, f: Filter) -> Result<ImageRes, ImageError> {
        let _ = app()?;
        if w == 0 || h == 0 {
            return Err(ImageError::InvalidSpec("resize dims must be non-zero".into()));
        }
        let img = image_from_res(src)?;
        let hscale = w as f64 / src.width as f64;
        let vscale = h as f64 / src.height as f64;
        let kernel = match f {
            Filter::Nearest => vops::Kernel::Nearest,
            Filter::Linear => vops::Kernel::Linear,
            Filter::Cubic => vops::Kernel::Cubic,
            Filter::Lanczos => vops::Kernel::Lanczos3,
        };
        let resized = map_err(
            vops::resize_with_opts(
                &img,
                hscale,
                &vops::ResizeOptions {
                    vscale,
                    kernel,
                    ..Default::default()
                },
            ),
            "resize_with_opts",
        )?;
        to_res(&resized, src.layout)
    }

    pub fn convert(src: &ImageRes, target: PixelLayout) -> Result<ImageRes, ImageError> {
        // libvips's colourspace op handles RGB<->GRAY; BGR is a byte-
        // swap the `image` crate already handles well. Route through
        // the pure-Rust impl for byte reordering / alpha add/drop —
        // libvips's colour ops aren't tuned for that.
        image_backend_shim::convert(src, target)
    }

    pub fn to_tensor(src: &ImageRes, spec: TensorSpec) -> Result<TensorPayload, ImageError> {
        // Chain: resize (if any) → convert → normalize/layout via
        // pure-Rust to_tensor_impl. Libvips wins on resize (matches
        // sharp/JS bit-exactly); the tail normalization is scalar
        // math that libvips's linear op could do but doesn't buy
        // anything over the Rust loop.
        let after_resize = if let Some((w, h, f)) = spec.resize {
            resize(src, w, h, f)?
        } else {
            src.clone()
        };
        let converted = convert(&after_resize, spec.target_layout)?;
        image_backend_shim::to_tensor_from_res(&converted, spec)
    }

    fn image_from_res(src: &ImageRes) -> Result<VipsImage, ImageError> {
        let bands = channels_of(src.layout) as i32;
        map_err(
            VipsImage::new_from_memory(
                &src.bytes,
                src.width as i32,
                src.height as i32,
                bands,
                vops::BandFormat::Uchar,
            ),
            "new_from_memory",
        )
    }

    // The pure-Rust convert / to_tensor tail lives at the module
    // root (not gated on the feature). Alias for readability.
    mod image_backend_shim {
        use super::super::*;
        pub fn convert(src: &ImageRes, target: PixelLayout) -> Result<ImageRes, ImageError> {
            super::super::convert_impl(src, target)
        }
        pub fn to_tensor_from_res(
            src: &ImageRes,
            spec: TensorSpec,
        ) -> Result<TensorPayload, ImageError> {
            // Reuse to_tensor_impl but bypass its resize step —
            // libvips already resized. Set resize=None to skip.
            let mut spec2 = spec;
            spec2.resize = None;
            super::super::to_tensor_impl(src, spec2)
        }
    }
}

#[cfg(feature = "libvips")]
use libvips_backend as backend;

#[cfg(not(feature = "libvips"))]
mod image_backend {
    use super::*;
    pub fn decode(bytes: &[u8], format: ImageFormat) -> Result<ImageRes, ImageError> {
        decode_impl(bytes, format)
    }
    pub fn resize(src: &ImageRes, w: u32, h: u32, f: Filter) -> Result<ImageRes, ImageError> {
        resize_impl(src, w, h, f)
    }
    pub fn convert(src: &ImageRes, target: PixelLayout) -> Result<ImageRes, ImageError> {
        convert_impl(src, target)
    }
    pub fn to_tensor(src: &ImageRes, spec: TensorSpec) -> Result<TensorPayload, ImageError> {
        to_tensor_impl(src, spec)
    }
}

#[cfg(not(feature = "libvips"))]
use image_backend as backend;

// ─────────────────────────────────────────────────────────────────────
// Backend impl (pure-Rust `image` crate) — default backend
// ─────────────────────────────────────────────────────────────────────
//
// Gated off when the libvips feature is on — nothing calls into these
// under libvips mode. Kept out of tests too (the tests below verify
// the pure-Rust path; running them under `--features libvips` would
// only check the stub's "Unsupported" arm which is table-stakes).

fn decode_impl(bytes: &[u8], format: ImageFormat) -> Result<ImageRes, ImageError> {
    let img = match format {
        ImageFormat::Auto => image::load_from_memory(bytes),
        ImageFormat::Png => {
            image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        }
        ImageFormat::Jpeg => {
            image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
        }
        ImageFormat::Webp => {
            image::load_from_memory_with_format(bytes, image::ImageFormat::WebP)
        }
        ImageFormat::Bmp => {
            image::load_from_memory_with_format(bytes, image::ImageFormat::Bmp)
        }
        ImageFormat::Tiff => {
            image::load_from_memory_with_format(bytes, image::ImageFormat::Tiff)
        }
    }
    .map_err(|e| ImageError::DecodeFailed(e.to_string()))?;

    // Normalise to RGBA8 as the storage layout regardless of source —
    // simplest invariant; downstream `convert` and `to-tensor` deal
    // with layout choices. Alpha becomes opaque for sources without
    // it. u8 is the only dtype v0.1 supports for decoded images
    // (matches the WIT header's "almost every browser-decoded image
    // is 8-bit unsigned" comment).
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(ImageRes {
        width: w,
        height: h,
        layout: PixelLayout::Rgba,
        dtype: PixelDtype::Uint8,
        bytes: rgba.into_raw(),
    })
}

fn resize_impl(
    src: &ImageRes,
    w: u32,
    h: u32,
    filter: Filter,
) -> Result<ImageRes, ImageError> {
    if w == 0 || h == 0 {
        return Err(ImageError::InvalidSpec("resize dimensions must be non-zero".into()));
    }
    if src.dtype != PixelDtype::Uint8 {
        return Err(ImageError::Unsupported(
            "resize v0.1 supports uint8 source only".into(),
        ));
    }

    let rgba = to_rgba_image(src)?;
    let filter_type = match filter {
        Filter::Nearest => image::imageops::FilterType::Nearest,
        Filter::Linear => image::imageops::FilterType::Triangle,
        Filter::Cubic => image::imageops::FilterType::CatmullRom,
        Filter::Lanczos => image::imageops::FilterType::Lanczos3,
    };
    let resized = image::imageops::resize(&rgba, w, h, filter_type);
    let (rw, rh) = resized.dimensions();
    let mut out = ImageRes {
        width: rw,
        height: rh,
        layout: PixelLayout::Rgba,
        dtype: PixelDtype::Uint8,
        bytes: resized.into_raw(),
    };
    // Restore the source layout so callers see resize as pixel-only,
    // not a layout change.
    if src.layout != PixelLayout::Rgba {
        out = convert_impl(&out, src.layout)?;
    }
    Ok(out)
}

fn convert_impl(src: &ImageRes, target: PixelLayout) -> Result<ImageRes, ImageError> {
    if src.layout == target {
        return Ok(src.clone());
    }
    if src.dtype != PixelDtype::Uint8 {
        return Err(ImageError::Unsupported(
            "convert v0.1 supports uint8 source only".into(),
        ));
    }
    let rgba = to_rgba_image(src)?;
    let (w, h) = rgba.dimensions();
    let out_channels = channels_of(target);
    let mut out = Vec::with_capacity((w * h * out_channels) as usize);
    for px in rgba.pixels() {
        let [r, g, b, a] = px.0;
        match target {
            PixelLayout::Rgb => out.extend_from_slice(&[r, g, b]),
            PixelLayout::Bgr => out.extend_from_slice(&[b, g, r]),
            PixelLayout::Rgba => out.extend_from_slice(&[r, g, b, a]),
            PixelLayout::Bgra => out.extend_from_slice(&[b, g, r, a]),
            PixelLayout::Gray => {
                // Rec. 601 luma.
                let y = (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32).round();
                out.push(y.clamp(0.0, 255.0) as u8);
            }
        }
    }
    Ok(ImageRes {
        width: w,
        height: h,
        layout: target,
        dtype: PixelDtype::Uint8,
        bytes: out,
    })
}

fn to_rgba_image(src: &ImageRes) -> Result<image::RgbaImage, ImageError> {
    let (w, h) = (src.width, src.height);
    let expected = (w * h * src.channels() * dtype_bytes(src.dtype)) as usize;
    if src.bytes.len() != expected {
        return Err(ImageError::InvalidImage(format!(
            "buffer length {} != expected {}",
            src.bytes.len(),
            expected
        )));
    }
    let mut out = image::RgbaImage::new(w, h);
    let src_c = src.channels() as usize;
    for (i, px) in out.pixels_mut().enumerate() {
        let base = i * src_c;
        let (r, g, b, a) = match src.layout {
            PixelLayout::Rgb => (src.bytes[base], src.bytes[base + 1], src.bytes[base + 2], 255),
            PixelLayout::Rgba => (
                src.bytes[base],
                src.bytes[base + 1],
                src.bytes[base + 2],
                src.bytes[base + 3],
            ),
            PixelLayout::Bgr => (src.bytes[base + 2], src.bytes[base + 1], src.bytes[base], 255),
            PixelLayout::Bgra => (
                src.bytes[base + 2],
                src.bytes[base + 1],
                src.bytes[base],
                src.bytes[base + 3],
            ),
            PixelLayout::Gray => (src.bytes[base], src.bytes[base], src.bytes[base], 255),
        };
        px.0 = [r, g, b, a];
    }
    Ok(out)
}

fn to_tensor_impl(src: &ImageRes, spec: TensorSpec) -> Result<TensorPayload, ImageError> {
    // 1. Optional resize.
    let after_resize: ImageRes = if let Some((w, h, f)) = spec.resize {
        resize_impl(src, w, h, f)?
    } else {
        src.clone()
    };

    // 2. Layout convert.
    let converted = convert_impl(&after_resize, spec.target_layout)?;

    let w = converted.width;
    let h = converted.height;
    let c = converted.channels();
    let n = (w * h * c) as usize;

    // 3. Validate normalization arity matches channel count.
    if spec.normalization.mean.len() as u32 != c
        || spec.normalization.std.len() as u32 != c
    {
        return Err(ImageError::InvalidSpec(format!(
            "normalization mean/std length must match channel count {}",
            c
        )));
    }

    // 4. Materialise per-pixel float32 in the source (spatial) order
    //    with normalization applied, then re-index by tensor-layout.
    let scale = if spec.normalization.apply_uint8_scale {
        1.0 / 255.0
    } else {
        1.0
    };
    let mean = &spec.normalization.mean;
    let std = &spec.normalization.std;

    // Temporary NHWC float32 buffer — same spatial order as the
    // source bytes, per-channel normalization applied.
    let mut nhwc = Vec::with_capacity(n);
    for i in 0..(w * h) as usize {
        for ch in 0..c as usize {
            let raw = converted.bytes[i * c as usize + ch] as f32 * scale;
            let val = (raw - mean[ch]) / std[ch];
            nhwc.push(val);
        }
    }

    // 5. Re-index by tensor-layout if NCHW requested.
    let ordered: Vec<f32> = match spec.tensor_layout {
        TensorLayout::Nhwc => nhwc,
        TensorLayout::Nchw => {
            let mut out = vec![0.0f32; n];
            let hw = (w * h) as usize;
            let cc = c as usize;
            for i in 0..hw {
                for ch in 0..cc {
                    out[ch * hw + i] = nhwc[i * cc + ch];
                }
            }
            out
        }
    };

    // 6. Convert to output dtype.
    let payload = match spec.output_dtype {
        PixelDtype::Float32 => TensorPayload::Float32(ordered),
        PixelDtype::Uint8 => {
            let bytes: Vec<u8> = ordered
                .into_iter()
                .map(|v| v.round().clamp(0.0, 255.0) as u8)
                .collect();
            TensorPayload::Uint8(bytes)
        }
        PixelDtype::Uint16 => {
            return Err(ImageError::Unsupported(
                "to-tensor output-dtype uint16 not supported in v0.1".into(),
            ));
        }
    };
    Ok(payload)
}

// ─────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_png(w: u32, h: u32) -> Vec<u8> {
        // Simple gradient in an RGBA image.
        let mut img = image::RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 255) / w.max(1)) as u8;
                let g = ((y * 255) / h.max(1)) as u8;
                img.put_pixel(x, y, image::Rgba([r, g, 128, 255]));
            }
        }
        let mut buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    #[test]
    fn decode_and_metadata() {
        let png = synthetic_png(32, 24);
        let decoded = decode_impl(&png, ImageFormat::Auto).unwrap();
        assert_eq!(decoded.width, 32);
        assert_eq!(decoded.height, 24);
        assert_eq!(decoded.channels(), 4);
        assert_eq!(decoded.layout, PixelLayout::Rgba);
        assert_eq!(decoded.dtype, PixelDtype::Uint8);
        assert_eq!(decoded.bytes.len(), (32 * 24 * 4) as usize);
    }

    #[test]
    fn resize_lanczos() {
        let png = synthetic_png(64, 64);
        let src = decode_impl(&png, ImageFormat::Auto).unwrap();
        let out = resize_impl(&src, 32, 32, Filter::Lanczos).unwrap();
        assert_eq!(out.width, 32);
        assert_eq!(out.height, 32);
        assert_eq!(out.bytes.len(), (32 * 32 * 4) as usize);
    }

    #[test]
    fn convert_rgba_to_rgb() {
        let png = synthetic_png(4, 4);
        let src = decode_impl(&png, ImageFormat::Auto).unwrap();
        let out = convert_impl(&src, PixelLayout::Rgb).unwrap();
        assert_eq!(out.layout, PixelLayout::Rgb);
        assert_eq!(out.channels(), 3);
        assert_eq!(out.bytes.len(), (4 * 4 * 3) as usize);
    }

    #[test]
    fn to_tensor_nchw_imagenet() {
        let png = synthetic_png(224, 224);
        let src = decode_impl(&png, ImageFormat::Auto).unwrap();
        let spec = TensorSpec {
            target_layout: PixelLayout::Rgb,
            tensor_layout: TensorLayout::Nchw,
            resize: Some((224, 224, Filter::Lanczos)),
            normalization: Normalization {
                mean: vec![0.485, 0.456, 0.406],
                std: vec![0.229, 0.224, 0.225],
                apply_uint8_scale: true,
            },
            output_dtype: PixelDtype::Float32,
        };
        let payload = to_tensor_impl(&src, spec).unwrap();
        match payload {
            TensorPayload::Float32(vals) => {
                assert_eq!(vals.len(), 3 * 224 * 224);
                // Sanity range: normalized ImageNet values live roughly
                // in [-3, 3].
                for &v in vals.iter().take(1024) {
                    assert!(v.is_finite());
                    assert!(v.abs() < 10.0);
                }
            }
            other => panic!("expected Float32 payload, got {:?}", other_kind(&other)),
        }
    }

    fn other_kind(p: &TensorPayload) -> &'static str {
        match p {
            TensorPayload::Float32(_) => "float32",
            TensorPayload::Float16(_) => "float16",
            TensorPayload::Int32(_) => "int32",
            TensorPayload::Int64(_) => "int64",
            TensorPayload::Uint8(_) => "uint8",
            TensorPayload::Int8(_) => "int8",
        }
    }
}
