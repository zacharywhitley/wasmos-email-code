//! ocr-pipeline-component — composes a text-region detector with
//! a text recognizer into a single `tegmentum:ai/vision.detect`
//! export.
//!
//! # Composition shape
//!
//! Under the unified detection model (2026-09-24), OCR is object
//! detection where `Detection.label` carries the recognized text.
//! This pipeline bridges two ROLES of that same verb:
//!
//!   1. `text-detect` plug — a text-region detector (CRAFT / DBNet
//!      / text-detect-component).  Returns per-region Detections
//!      with empty labels.
//!   2. `text-recognize` plug — a per-region text recognizer
//!      (trocr / tesseract).  Given a cropped region, returns
//!      Detections whose first entry's label is the recognized
//!      text.
//!
//! Both plugs export `tegmentum:ai/vision`; they're distinguished
//! at wac plug time by INSTANCE NAME, not interface signature.
//!
//! # Runtime
//!
//! `detect(source_image)`:
//!
//!   1. Poll cancel — abort pre-work if the caller already gave up.
//!   2. Call the `text-detect` plug on the source image → get
//!      per-region bboxes (labels empty).
//!   3. Decode source image once so we can crop per-region without
//!      re-decoding.
//!   4. For each region:
//!       * Poll cancel.
//!       * Crop the source image to the region's bbox.
//!       * Re-encode the crop as PNG.
//!       * Call the `text-recognize` plug on the crop → get the
//!         recognized text as the first Detection's label.
//!       * Emit one Detection with the SOURCE-SPACE bbox + the
//!         recognized text.
//!   5. Return the merged Vec<Detection>.
//!
//! Composition cost: N+1 sub-plug calls per full-page detect (one
//! detector + N recognizers, one per region).  A follow-on slice
//! can batch the recognizer calls when the plug supports it.

#[cfg(target_arch = "wasm32")]
mod component {
    wit_bindgen::generate!({
        world: "ocr-pipeline-component",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

#[cfg(target_arch = "wasm32")]
mod wasm_guest {
    extern crate alloc;
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;

    use crate::component::exports::tegmentum::ai::vision::{
        BoundingBox, Detection, DetectionOptions, Guest as VisionGuest, Image, ImageFormat,
        VisionError,
    };
    use crate::component::tegmentum::ai::cancel as cx;
    // Two distinct WIT interfaces — same signature, different
    // roles at composition time.  `tegmentum:ai/vision` for the
    // text-region detector; `tegmentum:ai/text-recognize` for the
    // per-region text recognizer.  Once wit-bindgen upgrades to
    // support aliased instance imports, this pair collapses to
    // two named instances of a single `vision` interface.
    use crate::component::tegmentum::ai::vision as detect_plug;
    use crate::component::tegmentum::ai::text_recognize as recognize_plug;

    pub struct Component;

    impl VisionGuest for Component {
        fn detect(
            img: Image,
            options: Option<DetectionOptions>,
        ) -> Result<Vec<Detection>, VisionError> {
            if cx::is_cancelled() {
                return Err(VisionError::InferenceFailed(
                    "cancelled before detect".to_string(),
                ));
            }

            // Stage 1: text-region detection on the full source
            // via the detect plug (imports come from a distinct
            // WIT instance than exports; bindgen generates distinct
            // Rust types even for identical WIT signatures, so we
            // shuttle bytes across the boundary explicitly).
            let sub_img_detect = detect_plug::Image {
                data: img.data.clone(),
                format: to_detect_format(img.format),
            };
            let sub_opts = options.as_ref().map(|o| detect_plug::DetectionOptions {
                confidence_threshold: o.confidence_threshold,
                iou_threshold: o.iou_threshold,
                max_detections: o.max_detections,
            });
            let regions =
                detect_plug::detect(&sub_img_detect, sub_opts).map_err(map_detect_err)?;

            if regions.is_empty() {
                return Ok(Vec::new());
            }

            // Stage 2: decode source image once for cropping.
            let source = decode_source(&img)?;

            // Stage 3: per-region crop + recognize + merge.
            let mut out = Vec::with_capacity(regions.len());
            for region in regions {
                if cx::is_cancelled() {
                    // Return what we have so far — partial output
                    // preserved.  Matches whisper's cancel semantics.
                    break;
                }
                let text = match recognize_crop(&source, region.box_.x, region.box_.y,
                    region.box_.width, region.box_.height) {
                    Ok(t) => t,
                    Err(e) => return Err(e),
                };
                out.push(Detection {
                    label: text,
                    confidence: region.confidence,
                    box_: BoundingBox {
                        x: region.box_.x,
                        y: region.box_.y,
                        width: region.box_.width,
                        height: region.box_.height,
                    },
                });
            }
            Ok(out)
        }
    }

    /// Decoded RGB HWC pixels + source dimensions.  Cached once
    /// across all per-region crop calls so we don't pay the
    /// decode cost N times.
    struct SourceImage {
        rgb: Vec<u8>,
        width: u32,
        height: u32,
    }

    fn decode_source(img: &Image) -> Result<SourceImage, VisionError> {
        use image::ImageFormat as ImgFmt;
        let img_fmt = match img.format {
            ImageFormat::Jpeg => ImgFmt::Jpeg,
            ImageFormat::Png => ImgFmt::Png,
            ImageFormat::Webp => ImgFmt::WebP,
        };
        let cursor = std::io::Cursor::new(&img.data);
        let decoded = image::load(std::io::BufReader::new(cursor), img_fmt)
            .map_err(|e| VisionError::InvalidInput(format!("source decode: {e}")))?;
        let rgb = decoded.into_rgb8();
        let (w, h) = (rgb.width(), rgb.height());
        Ok(SourceImage {
            rgb: rgb.into_raw(),
            width: w,
            height: h,
        })
    }

    /// Crop the source RGB HWC buffer to the (x, y, w, h) rect
    /// (pixel space), re-encode as PNG, and call the text-recognize
    /// plug on it.  Returns the first detection's label as the
    /// recognized text (the recognizer emits either one
    /// whole-crop detection for trocr-shape guests, or a flat
    /// list of per-word detections for tesseract-shape guests —
    /// slice-1 takes the first only; a follow-on can join labels
    /// in reading order across the returned list).
    ///
    /// Takes (x, y, w, h) as scalar f32 to sidestep bindgen's
    /// distinct BoundingBox types across import/export instances.
    fn recognize_crop(
        source: &SourceImage,
        bx: f32,
        by: f32,
        bw: f32,
        bh: f32,
    ) -> Result<String, VisionError> {
        // Clamp the bbox to the source dims — sub-detectors
        // occasionally emit boxes touching the edge.
        let x0 = (bx.max(0.0) as u32).min(source.width.saturating_sub(1));
        let y0 = (by.max(0.0) as u32).min(source.height.saturating_sub(1));
        let x1 = ((bx + bw).max(0.0) as u32).min(source.width);
        let y1 = ((by + bh).max(0.0) as u32).min(source.height);
        if x1 <= x0 || y1 <= y0 {
            return Err(VisionError::InvalidInput(format!(
                "bbox out of range or zero-area: x=[{x0},{x1}) y=[{y0},{y1}) source={}x{}",
                source.width, source.height,
            )));
        }
        let cw = x1 - x0;
        let ch = y1 - y0;

        // Copy sub-rectangle into a fresh RGB buffer.
        let mut sub = Vec::with_capacity((cw as usize) * (ch as usize) * 3);
        for y in y0..y1 {
            let row_start = ((y as usize) * (source.width as usize) + x0 as usize) * 3;
            let row_end = row_start + (cw as usize) * 3;
            sub.extend_from_slice(&source.rgb[row_start..row_end]);
        }

        // Re-encode as PNG so the sub-recognizer sees an Image
        // it can decode.  PNG is lossless — no re-encoding loss
        // hurts recognizer accuracy.
        let mut png_bytes: Vec<u8> = Vec::new();
        let cursor = std::io::Cursor::new(&mut png_bytes);
        image::ImageEncoder::write_image(
            image::codecs::png::PngEncoder::new(cursor),
            &sub,
            cw,
            ch,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| VisionError::InferenceFailed(format!("png encode: {e}")))?;

        // text_recognize's Image is bindgen-aliased to
        // detect_plug's Image (both come from the vision
        // interface via `use vision.{image}`); use the vision-
        // side ImageFormat directly.
        let crop_img = recognize_plug::Image {
            data: png_bytes,
            format: detect_plug::ImageFormat::Png,
        };
        let dets =
            recognize_plug::recognize(&crop_img, None).map_err(map_recognize_err)?;
        // Take the first detection's label — trocr-shape returns
        // exactly one whole-crop detection; tesseract-shape may
        // return per-word detections and we take the aggregate
        // (a follow-on slice can join labels in reading order
        // if the caller wants word-level output).
        Ok(dets
            .into_iter()
            .next()
            .map(|d| d.label)
            .unwrap_or_default())
    }

    fn to_detect_format(f: ImageFormat) -> detect_plug::ImageFormat {
        match f {
            ImageFormat::Jpeg => detect_plug::ImageFormat::Jpeg,
            ImageFormat::Png => detect_plug::ImageFormat::Png,
            ImageFormat::Webp => detect_plug::ImageFormat::Webp,
        }
    }

    fn map_detect_err(e: detect_plug::VisionError) -> VisionError {
        match e {
            detect_plug::VisionError::InvalidInput(m) => {
                VisionError::InvalidInput(format!("text-detect: {m}"))
            }
            detect_plug::VisionError::UnsupportedFormat(m) => {
                VisionError::UnsupportedFormat(format!("text-detect: {m}"))
            }
            detect_plug::VisionError::InferenceFailed(m) => {
                VisionError::InferenceFailed(format!("text-detect: {m}"))
            }
            detect_plug::VisionError::Unsupported(m) => {
                VisionError::Unsupported(format!("text-detect: {m}"))
            }
        }
    }

    fn map_recognize_err(e: recognize_plug::VisionError) -> VisionError {
        match e {
            recognize_plug::VisionError::InvalidInput(m) => {
                VisionError::InvalidInput(format!("text-recognize: {m}"))
            }
            recognize_plug::VisionError::UnsupportedFormat(m) => {
                VisionError::UnsupportedFormat(format!("text-recognize: {m}"))
            }
            recognize_plug::VisionError::InferenceFailed(m) => {
                VisionError::InferenceFailed(format!("text-recognize: {m}"))
            }
            recognize_plug::VisionError::Unsupported(m) => {
                VisionError::Unsupported(format!("text-recognize: {m}"))
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
use wasm_guest::Component;

#[cfg(target_arch = "wasm32")]
component::export!(Component with_types_in component);

#[cfg(not(target_arch = "wasm32"))]
fn _native_placeholder() {}
