//! §18 RoI-extract wasm component.
//!
//! Wraps the pure-Rust RoI-extraction logic in a wit-bindgen
//! shell that exports `tegmentum:cognition-vision/roi-extract@1.0.0`.
//! The implementation is byte-identical to
//! `cognition-hand-landmark-runtime::roi_extract::run`; keep
//! it in sync when the runtime crate's algorithm changes.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "roi-extract-component",
            path: "wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::cognition_vision::roi_extract::Guest as RoiExtractGuest;
    use bindings::tegmentum::cognition_vision::types::{
        DetectionList, Image, PixelFormat,
    };

    struct Component;

    impl RoiExtractGuest for Component {
        fn run(source: Image, boxes: DetectionList, padding_ratio: f32) -> Image {
            let Some(det) = boxes.detections.first() else {
                return source;
            };
            let bpp = bytes_per_pixel(source.format);
            if bpp == 0 {
                return source;
            }
            let padding = padding_ratio.max(0.0);
            let bbox = &det.bbox;
            let pad_w = bbox.width * padding;
            let pad_h = bbox.height * padding;
            let x0 = (bbox.x - pad_w).max(0.0) as u32;
            let y0 = (bbox.y - pad_h).max(0.0) as u32;
            let x1 = ((bbox.x + bbox.width + pad_w).min(source.width as f32)) as u32;
            let y1 = ((bbox.y + bbox.height + pad_h).min(source.height as f32)) as u32;
            let crop_w = x1.saturating_sub(x0);
            let crop_h = y1.saturating_sub(y0);
            if crop_w == 0 || crop_h == 0 {
                return source;
            }
            let stride = source.width as usize * bpp;
            let mut data = Vec::with_capacity((crop_w * crop_h) as usize * bpp);
            for row in y0..y1 {
                let start = row as usize * stride + x0 as usize * bpp;
                let end = start + crop_w as usize * bpp;
                if end > source.data.len() {
                    break;
                }
                data.extend_from_slice(&source.data[start..end]);
            }
            Image {
                width: crop_w,
                height: crop_h,
                format: source.format,
                data,
            }
        }
    }

    fn bytes_per_pixel(format: PixelFormat) -> usize {
        match format {
            PixelFormat::Rgb8 | PixelFormat::Bgr8 => 3,
            PixelFormat::Rgba8 => 4,
            PixelFormat::Gray8 => 1,
            PixelFormat::Gray16 => 2,
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
