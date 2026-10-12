//! §18 resize+normalize wasm component.
//!
//! Wraps the pure-Rust nearest-neighbor resize + mean/std
//! normalization logic in a wit-bindgen shell that exports
//! `tegmentum:cognition-vision/resize-normalize@1.0.0`.  The
//! implementation is byte-identical to
//! `cognition-hand-landmark-runtime::resize_normalize::run`;
//! keep it in sync when the runtime crate's algorithm
//! changes.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "resize-normalize-component",
            path: "wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::cognition_vision::resize_normalize::Guest as ResizeNormalizeGuest;
    use bindings::tegmentum::cognition_vision::types::{Image, PixelFormat};

    struct Component;

    impl ResizeNormalizeGuest for Component {
        fn run(
            input: Image,
            target_width: u32,
            target_height: u32,
            mean: Vec<f32>,
            std: Vec<f32>,
        ) -> Image {
            if target_width == 0 || target_height == 0 {
                return input;
            }
            let channels = channel_count(input.format);
            if channels == 0 {
                return input;
            }

            let bpp = channels;
            let sw = input.width as usize;
            let sh = input.height as usize;
            let tw = target_width as usize;
            let th = target_height as usize;
            let mut resized = vec![0u8; tw * th * bpp];
            for ty in 0..th {
                let sy = (ty * sh) / th.max(1);
                for tx in 0..tw {
                    let sx = (tx * sw) / tw.max(1);
                    let src_off = (sy * sw + sx) * bpp;
                    let dst_off = (ty * tw + tx) * bpp;
                    if src_off + bpp <= input.data.len() {
                        resized[dst_off..dst_off + bpp]
                            .copy_from_slice(&input.data[src_off..src_off + bpp]);
                    }
                }
            }

            if mean.len() == channels && std.len() == channels {
                for pixel in resized.chunks_exact_mut(bpp) {
                    for (ch, byte) in pixel.iter_mut().enumerate() {
                        let f = *byte as f32 / 255.0;
                        let denom = std[ch].max(1e-8);
                        let normalized = (f - mean[ch]) / denom;
                        let out = (normalized * 255.0).clamp(0.0, 255.0);
                        *byte = out as u8;
                    }
                }
            }

            Image {
                width: target_width,
                height: target_height,
                format: input.format,
                data: resized,
            }
        }
    }

    fn channel_count(format: PixelFormat) -> usize {
        match format {
            PixelFormat::Rgb8 | PixelFormat::Bgr8 => 3,
            PixelFormat::Rgba8 => 4,
            PixelFormat::Gray8 => 1,
            PixelFormat::Gray16 => 1,
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
