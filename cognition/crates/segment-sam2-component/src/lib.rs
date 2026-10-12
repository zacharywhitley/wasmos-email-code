// SAM-2 (Segment-Anything V2) prompt-driven segmentation semantic
// guest.  Exports `tegmentum:ai/segment`; imports
// `tegmentum:ai/inference`.
//
// Model bundle convention (matches Meta's SAM-2 ONNX exports at
// facebook/sam2-* on HF):
//
//   graphs: ["encoder", "decoder"]
//
//   encoder inputs:
//     pixel_values [1, 3, 1024, 1024] — normalised to SAM-2's mean/std
//   encoder outputs:
//     image_embed  [1, 256, 64, 64]
//
//   decoder inputs:
//     image_embed      [1, 256, 64, 64]
//     point_coords     [1, N, 2]  — pixel-space coords in the
//                                     1024×1024 encoder frame
//     point_labels     [1, N]     — 1 pos, 0 neg, 2 box-TL, 3 box-BR
//     mask_input       [1, 1, 256, 256] — prior mask; zeros = no prior
//     has_mask_input   [1]        — 0.0 / 1.0
//     orig_im_size     [2]        — (h, w) of the source image
//   decoder outputs:
//     masks            [1, K, H_src, W_src] — logits, sigmoid at 0
//     iou_predictions  [1, K]     — per-mask IoU quality estimate
//
// Pipeline per `segment()` call:
//   1. decode image, resize to 1024×1024 for the encoder
//   2. encode prompts (points / boxes / grid) into
//      `point_coords` / `point_labels` — coords in encoder frame
//   3. run encoder once
//   4. run decoder once per prompt group (single-batch)
//   5. pick the top-IoU mask, threshold at 0, remap to caller
//      requested `mask-format`

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "sam2-segmenter",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::segment::{
    BitmapMask, BoxPrompt, Guest, Image, ImageFormat, Mask, MaskFormat, PointCoord, PointPrompt,
    Prompt, RleMask, SegmentError, SegmentOptions, SegmentResult, TensorMask,
};
use bindings::tegmentum::ai::inference::{
    self as inf, Dim, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "sam2";
const ENCODER_GRAPH: &str = "encoder";
const DECODER_GRAPH: &str = "decoder";
const ENCODER_INPUT: &str = "pixel_values";
const ENCODER_OUTPUT: &str = "image_embed";
const DECODER_MASKS: &str = "masks";
const DECODER_IOU: &str = "iou_predictions";
const ENCODER_TARGET: u32 = 1024;
const DEFAULT_SCORE_THRESHOLD: f32 = 0.5;

// Diffusionstudio SAM-2.1 shape — multi-scale encoder outputs +
// different decoder tensor names.  Dispatched at runtime by
// inspecting the encoder graph's output schema.
const DS_FEATS0: &str = "feats0";
const DS_FEATS1: &str = "feats1";
const DS_FEATS2: &str = "feats2";
const DS_FEATS2_NO_MEM: &str = "feats2_no_mem";
const DS_FEATS2_COND: &str = "feats2_cond";
const DS_DECODER_LOW: &str = "low_res_mask";
const DS_DECODER_HIGH: &str = "high_res_mask";
const DS_DECODER_IOU: &str = "iou";
const DS_INPUT_POINTS: &str = "input_points";
const DS_INPUT_LABELS: &str = "input_labels";

/// Which SAM-2 ONNX export shape the loaded model declares.  Picked
/// at load time via `discover_variant()` — the two shapes differ in
/// encoder output tensor names and decoder input layout, so each
/// branch builds its own decoder-input vec.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SamVariant {
    /// Original Meta SAM-2 export (`image_embed [1,256,64,64]` encoder output,
    /// `point_coords`/`point_labels`/`has_mask_input` decoder inputs).
    Original,
    /// diffusionstudio/sam2.1-tiny-video-onnx-fp16 shape (multi-scale
    /// `feats0`/`feats1`/`feats2_cond` + `input_points`/`input_labels`).
    DiffusionStudio,
}

fn discover_variant(model: &inf::Model) -> SamVariant {
    if let Some(schema) = model.schema(ENCODER_GRAPH.into()) {
        let has_feats0 = schema.outputs.iter().any(|o| o.name == DS_FEATS0);
        let has_feats1 = schema.outputs.iter().any(|o| o.name == DS_FEATS1);
        if has_feats0 && has_feats1 {
            return SamVariant::DiffusionStudio;
        }
    }
    SamVariant::Original
}

// SAM-2 image encoder normalisation (matches Meta's config).
const MEAN_R: f32 = 0.485;
const MEAN_G: f32 = 0.456;
const MEAN_B: f32 = 0.406;
const STD_R: f32 = 0.229;
const STD_G: f32 = 0.224;
const STD_B: f32 = 0.225;

// Label conventions from SAM's decoder inputs.
const LABEL_POSITIVE: f32 = 1.0;
const LABEL_NEGATIVE: f32 = 0.0;
const LABEL_BOX_TL: f32 = 2.0;
const LABEL_BOX_BR: f32 = 3.0;

impl Guest for Component {
    fn segment(
        image: Image,
        options: Option<SegmentOptions>,
    ) -> Result<Vec<SegmentResult>, SegmentError> {
        segment_impl(&image, options.as_ref())
    }
}

fn segment_impl(
    image: &Image,
    options: Option<&SegmentOptions>,
) -> Result<Vec<SegmentResult>, SegmentError> {
    if image.data.is_empty() {
        return Err(SegmentError::InvalidInput("image bytes empty".into()));
    }
    let score_threshold = options
        .and_then(|o| o.score_threshold)
        .unwrap_or(DEFAULT_SCORE_THRESHOLD);
    let mask_format = options
        .and_then(|o| o.mask_format)
        .unwrap_or(MaskFormat::Bitmap);
    let prompts: &[Prompt] = options.map(|o| o.prompts.as_slice()).unwrap_or(&[]);

    let decoded = decode_rgb(&image.data, image.format)?;
    if decoded.width == 0 || decoded.height == 0 {
        return Err(SegmentError::InvalidInput(format!(
            "decoded image has zero dim: {}x{}",
            decoded.width, decoded.height
        )));
    }

    let model = inf::load(MODEL_NAME).map_err(|e| {
        SegmentError::InferenceFailed(format!(
            "load({MODEL_NAME}) failed: {}",
            err_display(&e)
        ))
    })?;

    let target = discover_target_size(&model);
    let (resized, tw, th) =
        resize_bilinear(&decoded.rgb, decoded.width, decoded.height, target, target)?;
    let chw = normalise_to_chw(&resized, tw, th);

    // Encoder pass.
    let encoder_input = NamedTensor {
        name: ENCODER_INPUT.into(),
        value: Tensor {
            shape: vec![1, 3, th, tw],
            data: TensorData::Float32(chw),
        },
    };
    let variant = discover_variant(&model);
    let encoder_outputs = inf::invoke(&model, ENCODER_GRAPH, &[encoder_input]).map_err(|e| {
        SegmentError::InferenceFailed(format!(
            "invoke('{ENCODER_GRAPH}') failed: {}",
            err_display(&e)
        ))
    })?;
    // Shape-dependent encoder-output collection.
    let encoder_tensors: Vec<NamedTensor> = match variant {
        SamVariant::Original => {
            let image_embed = encoder_outputs
                .into_iter()
                .find(|t| t.name == ENCODER_OUTPUT)
                .ok_or_else(|| {
                    SegmentError::InferenceFailed(format!(
                        "encoder output {ENCODER_OUTPUT} missing"
                    ))
                })?;
            vec![image_embed]
        }
        SamVariant::DiffusionStudio => {
            // Collect multi-scale feats + rename feats2 → feats2_cond for
            // the decoder's expected input name.  Preserve feats0 + feats1
            // as-is.
            let mut collected: Vec<NamedTensor> = Vec::with_capacity(3);
            for name in [DS_FEATS0, DS_FEATS1, DS_FEATS2] {
                let t = encoder_outputs
                    .iter()
                    .find(|t| t.name == name)
                    .cloned()
                    .ok_or_else(|| {
                        SegmentError::InferenceFailed(format!(
                            "diffusionstudio encoder output {name} missing"
                        ))
                    })?;
                // feats2 enters the decoder as `feats2_cond`.
                let out_name = if name == DS_FEATS2 { DS_FEATS2_COND } else { name };
                collected.push(NamedTensor { name: out_name.into(), value: t.value });
            }
            collected
        }
    };

    let prompt_groups = split_prompt_groups(prompts, decoded.width, decoded.height, target);
    if prompt_groups.is_empty() {
        return Err(SegmentError::Unsupported(
            "SAM-2 requires at least one prompt (point / box / grid); automatic-mask mode not yet implemented on this guest".into(),
        ));
    }

    let mut out = Vec::new();
    for group in prompt_groups {
        let (coords, labels) = encode_prompt_group(&group);
        let decoder_inputs = build_decoder_inputs(
            variant,
            &encoder_tensors,
            coords,
            labels,
            decoded.width,
            decoded.height,
        );
        let decoder_outputs = inf::invoke(&model, DECODER_GRAPH, &decoder_inputs).map_err(|e| {
            SegmentError::InferenceFailed(format!(
                "invoke('{DECODER_GRAPH}') failed: {}",
                err_display(&e)
            ))
        })?;
        let (masks_name, iou_name) = match variant {
            SamVariant::Original => (DECODER_MASKS, DECODER_IOU),
            SamVariant::DiffusionStudio => (DS_DECODER_HIGH, DS_DECODER_IOU),
        };
        let masks = take_f32_by_name(&decoder_outputs, masks_name)?;
        let ious = take_f32_by_name(&decoder_outputs, iou_name)?;
        let selected = select_top_mask(&masks.0, &masks.1, &ious.0, decoded.width, decoded.height)?;

        if selected.score < score_threshold {
            continue;
        }
        let mask = emit_mask(selected.bitmap, decoded.width, decoded.height, mask_format);
        out.push(SegmentResult {
            label: None,
            score: Some(selected.score),
            mask,
        });
    }
    Ok(out)
}

/// One prompt group = one call to the decoder.  Point / box
/// prompts group individually; a `grid(N)` prompt fans out into
/// N² independent single-point groups so each point yields one
/// mask.
struct PromptGroup {
    /// Points in encoder-frame coordinates (0..1024 for the
    /// SAM-2 default) with SAM labels.
    points: Vec<(f32, f32, f32)>,
}

fn split_prompt_groups(
    prompts: &[Prompt],
    src_w: u32,
    src_h: u32,
    encoder_target: u32,
) -> Vec<PromptGroup> {
    let sx = encoder_target as f32 / src_w.max(1) as f32;
    let sy = encoder_target as f32 / src_h.max(1) as f32;
    let mut out = Vec::new();
    for p in prompts {
        match p {
            Prompt::Point(PointPrompt { x, y, positive }) => {
                out.push(PromptGroup {
                    points: vec![(
                        x * sx,
                        y * sy,
                        if *positive { LABEL_POSITIVE } else { LABEL_NEGATIVE },
                    )],
                });
            }
            Prompt::Box(BoxPrompt {
                x,
                y,
                width,
                height,
            }) => {
                out.push(PromptGroup {
                    points: vec![
                        (x * sx, y * sy, LABEL_BOX_TL),
                        (
                            (x + width) * sx,
                            (y + height) * sy,
                            LABEL_BOX_BR,
                        ),
                    ],
                });
            }
            Prompt::Grid(n) => {
                let n = (*n).max(1);
                let step_x = src_w as f32 / (n + 1) as f32;
                let step_y = src_h as f32 / (n + 1) as f32;
                for j in 1..=n {
                    for i in 1..=n {
                        let x = i as f32 * step_x;
                        let y = j as f32 * step_y;
                        out.push(PromptGroup {
                            points: vec![(x * sx, y * sy, LABEL_POSITIVE)],
                        });
                    }
                }
            }
        }
    }
    out
}

fn encode_prompt_group(group: &PromptGroup) -> (Vec<f32>, Vec<f32>) {
    // Flatten to `[1, N, 2]` coord tensor + `[1, N]` label tensor.
    let mut coords = Vec::with_capacity(group.points.len() * 2);
    let mut labels = Vec::with_capacity(group.points.len());
    for (x, y, l) in &group.points {
        coords.push(*x);
        coords.push(*y);
        labels.push(*l);
    }
    (coords, labels)
}

fn build_decoder_inputs(
    variant: SamVariant,
    encoder_tensors: &[NamedTensor],
    coords: Vec<f32>,
    labels: Vec<f32>,
    src_w: u32,
    src_h: u32,
) -> Vec<NamedTensor> {
    match variant {
        SamVariant::Original => build_decoder_inputs_original(
            encoder_tensors.first().expect("original variant: image_embed present"),
            coords,
            labels,
            src_w,
            src_h,
        ),
        SamVariant::DiffusionStudio => build_decoder_inputs_diffusionstudio(
            encoder_tensors,
            coords,
            labels,
        ),
    }
}

fn build_decoder_inputs_original(
    image_embed: &NamedTensor,
    coords: Vec<f32>,
    labels: Vec<f32>,
    src_w: u32,
    src_h: u32,
) -> Vec<NamedTensor> {
    let n_points = labels.len() as u32;
    let empty_mask = vec![0f32; 256 * 256];
    vec![
        image_embed.clone(),
        NamedTensor {
            name: "point_coords".into(),
            value: Tensor {
                shape: vec![1, n_points, 2],
                data: TensorData::Float32(coords),
            },
        },
        NamedTensor {
            name: "point_labels".into(),
            value: Tensor {
                shape: vec![1, n_points],
                data: TensorData::Float32(labels),
            },
        },
        NamedTensor {
            name: "mask_input".into(),
            value: Tensor {
                shape: vec![1, 1, 256, 256],
                data: TensorData::Float32(empty_mask),
            },
        },
        NamedTensor {
            name: "has_mask_input".into(),
            value: Tensor {
                shape: vec![1],
                data: TensorData::Float32(vec![0.0]),
            },
        },
        NamedTensor {
            name: "orig_im_size".into(),
            value: Tensor {
                shape: vec![2],
                data: TensorData::Int64(vec![src_h as i64, src_w as i64]),
            },
        },
    ]
}

fn build_decoder_inputs_diffusionstudio(
    encoder_tensors: &[NamedTensor],
    coords: Vec<f32>,
    labels: Vec<f32>,
) -> Vec<NamedTensor> {
    // Diffusionstudio decoder: feats0 + feats1 + feats2_cond +
    // input_points `[1, 1, N, 2]` + input_labels `[1, 1, N]`.
    let n_points = labels.len() as u32;
    let mut inputs: Vec<NamedTensor> = encoder_tensors.to_vec();
    inputs.push(NamedTensor {
        name: DS_INPUT_POINTS.into(),
        value: Tensor {
            shape: vec![1, 1, n_points, 2],
            data: TensorData::Float32(coords),
        },
    });
    inputs.push(NamedTensor {
        name: DS_INPUT_LABELS.into(),
        value: Tensor {
            shape: vec![1, 1, n_points],
            data: TensorData::Float32(labels),
        },
    });
    inputs
}

struct SelectedMask {
    bitmap: Vec<u8>,
    score: f32,
}

fn select_top_mask(
    masks: &[f32],
    mask_shape: &[u32],
    ious: &[f32],
    src_w: u32,
    src_h: u32,
) -> Result<SelectedMask, SegmentError> {
    // Decoder output: `[1, K, H_src, W_src]`.  SAM-2 sets K=3 in
    // multimask mode.
    if mask_shape.len() != 4 || mask_shape[0] != 1 {
        return Err(SegmentError::InferenceFailed(format!(
            "unexpected decoder mask shape {mask_shape:?}"
        )));
    }
    let k = mask_shape[1] as usize;
    let mh = mask_shape[2];
    let mw = mask_shape[3];
    if ious.len() != k {
        return Err(SegmentError::InferenceFailed(format!(
            "iou_predictions len {} != mask K {k}",
            ious.len()
        )));
    }
    let (best_k, &best_iou) = ious
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
        .ok_or_else(|| SegmentError::InferenceFailed("no masks emitted".into()))?;
    let per_mask = (mh * mw) as usize;
    let slice = &masks[best_k * per_mask..(best_k + 1) * per_mask];
    let mut bitmap = vec![0u8; per_mask];
    for (i, v) in slice.iter().enumerate() {
        // SAM emits mask logits — sigmoid at 0.0 threshold =
        // pixel is part of the mask.
        if *v > 0.0 {
            bitmap[i] = 1;
        }
    }
    // The decoder resizes its 256x256 low-res output back to
    // orig_im_size internally in most SAM-2 exports.  When it
    // doesn't (some Xenova exports leave it at 256x256), we
    // resize here.
    let (bitmap, out_w, out_h) = if mw == src_w && mh == src_h {
        (bitmap, mw, mh)
    } else {
        (
            resize_binary_nearest(&bitmap, mw, mh, src_w, src_h),
            src_w,
            src_h,
        )
    };
    let _ = (out_w, out_h);
    Ok(SelectedMask {
        bitmap,
        score: best_iou.clamp(0.0, 1.0),
    })
}

fn resize_binary_nearest(
    bitmap: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let mut out = vec![0u8; (dst_w * dst_h) as usize];
    let scale_x = src_w as f32 / dst_w.max(1) as f32;
    let scale_y = src_h as f32 / dst_h.max(1) as f32;
    for y in 0..dst_h {
        let sy = ((y as f32 + 0.5) * scale_y).floor() as u32;
        let sy = sy.min(src_h - 1);
        for x in 0..dst_w {
            let sx = ((x as f32 + 0.5) * scale_x).floor() as u32;
            let sx = sx.min(src_w - 1);
            out[(y * dst_w + x) as usize] = bitmap[(sy * src_w + sx) as usize];
        }
    }
    out
}

fn emit_mask(bitmap: Vec<u8>, width: u32, height: u32, format: MaskFormat) -> Mask {
    match format {
        MaskFormat::Bitmap => Mask::Bitmap(BitmapMask {
            data: bitmap,
            width,
            height,
        }),
        MaskFormat::Rle => {
            let rle = encode_rle_coco(&bitmap, width, height);
            Mask::Rle(RleMask {
                data: rle,
                encoding: "coco-uncompressed-rle".into(),
                width,
                height,
            })
        }
        MaskFormat::Tensor => {
            let mut data = Vec::with_capacity(bitmap.len() * 4);
            for b in &bitmap {
                let v: f32 = if *b != 0 { 1.0 } else { 0.0 };
                data.extend_from_slice(&v.to_le_bytes());
            }
            Mask::Tensor(TensorMask {
                data,
                width,
                height,
            })
        }
        MaskFormat::Polygon => {
            let rings = trace_polygon_rings(&bitmap, width, height);
            Mask::Polygon(rings)
        }
    }
}

/// COCO uncompressed-RLE — see `segment-component`'s
/// `encode_rle_coco` for format details.  Duplicated here to
/// keep the guest a single tightly-scoped wasm; the algorithm
/// is short and identical.
fn encode_rle_coco(bitmap: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || bitmap.len() != w * h {
        return Vec::new();
    }
    let mut runs: Vec<u32> = Vec::new();
    let mut current: u8 = 0;
    let mut run: u32 = 0;
    for x in 0..w {
        for y in 0..h {
            let v: u8 = if bitmap[y * w + x] != 0 { 1 } else { 0 };
            if v == current {
                run += 1;
            } else {
                runs.push(run);
                current ^= 1;
                run = 1;
            }
        }
    }
    runs.push(run);
    let mut out = Vec::with_capacity(runs.len() * 4);
    for r in runs {
        out.extend_from_slice(&r.to_le_bytes());
    }
    out
}

/// Same Moore-neighbor tracing shape as the sibling
/// `segment-component`.  Duplicated locally rather than shared
/// through a helper crate to keep the guest a single tightly-
/// scoped wasm; the algorithm is short.
fn trace_polygon_rings(bitmap: &[u8], width: u32, height: u32) -> Vec<Vec<PointCoord>> {
    let w = width as i32;
    let h = height as i32;
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let mut visited = vec![false; (width * height) as usize];
    let dx: [i32; 8] = [1, 1, 0, -1, -1, -1, 0, 1];
    let dy: [i32; 8] = [0, 1, 1, 1, 0, -1, -1, -1];
    let is_on = |x: i32, y: i32| -> bool {
        x >= 0 && x < w && y >= 0 && y < h && bitmap[(y * w + x) as usize] != 0
    };
    let mut rings = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            if visited[idx] || bitmap[idx] == 0 {
                continue;
            }
            // Boundary trace.
            let mut ring = Vec::new();
            let mut cx = x;
            let mut cy = y;
            let mut prev_dir: usize = 6;
            let mut first_move: Option<(i32, i32, usize)> = None;
            let max_len = (w * h * 2) as usize;
            loop {
                ring.push(PointCoord {
                    x: cx as f32,
                    y: cy as f32,
                });
                let start_scan = (prev_dir + 6) % 8;
                let mut next: Option<(i32, i32, usize)> = None;
                for i in 0..8 {
                    let d = (start_scan + i) % 8;
                    let nx = cx + dx[d];
                    let ny = cy + dy[d];
                    if is_on(nx, ny) {
                        next = Some((nx, ny, d));
                        break;
                    }
                }
                let Some((nx, ny, dir)) = next else {
                    break;
                };
                if let Some(fm) = first_move {
                    if fm == (nx, ny, dir) && cx == x && cy == y {
                        break;
                    }
                } else {
                    first_move = Some((nx, ny, dir));
                }
                cx = nx;
                cy = ny;
                prev_dir = dir;
                if ring.len() > max_len {
                    break;
                }
            }
            rings.push(ring);
            // Flood-fill visited.
            let mut stack = vec![(x, y)];
            while let Some((sx, sy)) = stack.pop() {
                if sx < 0 || sx >= w || sy < 0 || sy >= h {
                    continue;
                }
                let sidx = (sy * w + sx) as usize;
                if visited[sidx] || bitmap[sidx] == 0 {
                    continue;
                }
                visited[sidx] = true;
                stack.push((sx + 1, sy));
                stack.push((sx - 1, sy));
                stack.push((sx, sy + 1));
                stack.push((sx, sy - 1));
            }
        }
    }
    rings
}

fn discover_target_size(model: &inf::Model) -> u32 {
    let Some(schema) = model.schema(ENCODER_GRAPH.into()) else {
        return ENCODER_TARGET;
    };
    let Some(input) = schema.inputs.iter().find(|s| s.name == ENCODER_INPUT)
    else {
        return ENCODER_TARGET;
    };
    if input.shape.len() != 4 {
        return ENCODER_TARGET;
    }
    match (&input.shape[2], &input.shape[3]) {
        (Dim::Fixed(h), Dim::Fixed(w)) if h == w => *h,
        _ => ENCODER_TARGET,
    }
}

struct DecodedImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

fn decode_rgb(data: &[u8], format: ImageFormat) -> Result<DecodedImage, SegmentError> {
    let format_enum = match format {
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Webp => image::ImageFormat::WebP,
    };
    let img = image::load_from_memory_with_format(data, format_enum).map_err(|e| {
        SegmentError::InvalidInput(format!("{format_enum:?} decode failed: {e}"))
    })?;
    let rgb = img.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok(DecodedImage {
        width,
        height,
        rgb: rgb.into_raw(),
    })
}

fn resize_bilinear(
    rgb: &[u8],
    src_w: u32,
    src_h: u32,
    target_w: u32,
    target_h: u32,
) -> Result<(Vec<u8>, u32, u32), SegmentError> {
    if target_w == 0 || target_h == 0 {
        return Err(SegmentError::InvalidInput(format!(
            "target size zero: {target_w}x{target_h}"
        )));
    }
    let scale_x = src_w as f32 / target_w as f32;
    let scale_y = src_h as f32 / target_h as f32;
    let mut out = vec![0u8; (target_w * target_h * 3) as usize];
    for y in 0..target_h {
        let sy = (y as f32 + 0.5) * scale_y - 0.5;
        let sy0 = sy.floor().max(0.0) as u32;
        let sy1 = (sy0 + 1).min(src_h - 1);
        let ty = (sy - sy0 as f32).clamp(0.0, 1.0);
        for x in 0..target_w {
            let sx = (x as f32 + 0.5) * scale_x - 0.5;
            let sx0 = sx.floor().max(0.0) as u32;
            let sx1 = (sx0 + 1).min(src_w - 1);
            let tx = (sx - sx0 as f32).clamp(0.0, 1.0);
            let a = pixel(rgb, src_w, sx0, sy0);
            let b = pixel(rgb, src_w, sx1, sy0);
            let c = pixel(rgb, src_w, sx0, sy1);
            let d = pixel(rgb, src_w, sx1, sy1);
            let dst_idx = ((y * target_w + x) * 3) as usize;
            for ch in 0..3 {
                let top = a[ch] as f32 * (1.0 - tx) + b[ch] as f32 * tx;
                let bot = c[ch] as f32 * (1.0 - tx) + d[ch] as f32 * tx;
                let v = top * (1.0 - ty) + bot * ty;
                out[dst_idx + ch] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok((out, target_w, target_h))
}

fn pixel(rgb: &[u8], stride_w: u32, x: u32, y: u32) -> [u8; 3] {
    let idx = ((y * stride_w + x) * 3) as usize;
    [rgb[idx], rgb[idx + 1], rgb[idx + 2]]
}

fn normalise_to_chw(rgb: &[u8], width: u32, height: u32) -> Vec<f32> {
    let n = (width * height) as usize;
    let mut planes: [Vec<f32>; 3] = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    for i in 0..n {
        let r = rgb[i * 3] as f32 / 255.0;
        let g = rgb[i * 3 + 1] as f32 / 255.0;
        let b = rgb[i * 3 + 2] as f32 / 255.0;
        planes[0].push((r - MEAN_R) / STD_R);
        planes[1].push((g - MEAN_G) / STD_G);
        planes[2].push((b - MEAN_B) / STD_B);
    }
    let mut out = Vec::with_capacity(3 * n);
    for plane in planes {
        out.extend(plane);
    }
    out
}

fn take_f32_by_name(
    outputs: &[NamedTensor],
    name: &str,
) -> Result<(Vec<f32>, Vec<u32>), SegmentError> {
    let nt = outputs.iter().find(|o| o.name == name).ok_or_else(|| {
        SegmentError::InferenceFailed(format!("missing output tensor: {name}"))
    })?;
    let data = match &nt.value.data {
        TensorData::Float32(v) => v.clone(),
        other => {
            return Err(SegmentError::InferenceFailed(format!(
                "output {name} has non-f32 data: {other:?}"
            )));
        }
    };
    Ok((data, nt.value.shape.clone()))
}

fn err_display(e: &InferenceError) -> String {
    match e {
        InferenceError::ModelNotFound(s) => format!("model-not-found: {s}"),
        InferenceError::UnknownGraph(s) => format!("unknown-graph: {s}"),
        InferenceError::InvalidInput(s) => format!("invalid-input: {s}"),
        InferenceError::ExecutionFailed(s) => format!("execution-failed: {s}"),
        InferenceError::Unsupported(s) => format!("unsupported: {s}"),
    }
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_prompt_lands_in_encoder_frame() {
        // 100×200 source → 1024 encoder → coords should scale
        // sx = 10.24, sy = 5.12.
        let prompts = [Prompt::Point(PointPrompt {
            x: 10.0,
            y: 20.0,
            positive: true,
        })];
        let groups = split_prompt_groups(&prompts, 100, 200, 1024);
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(g.points.len(), 1);
        let (x, y, l) = g.points[0];
        assert!((x - 102.4).abs() < 1e-3);
        assert!((y - 102.4).abs() < 1e-3);
        assert_eq!(l, LABEL_POSITIVE);
    }

    #[test]
    fn box_prompt_lands_two_labelled_corners() {
        let prompts = [Prompt::Box(BoxPrompt {
            x: 10.0,
            y: 20.0,
            width: 30.0,
            height: 40.0,
        })];
        let groups = split_prompt_groups(&prompts, 100, 100, 1024);
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(g.points.len(), 2);
        assert_eq!(g.points[0].2, LABEL_BOX_TL);
        assert_eq!(g.points[1].2, LABEL_BOX_BR);
    }

    #[test]
    fn grid_prompt_fans_out_into_n_squared_groups() {
        let prompts = [Prompt::Grid(4)];
        let groups = split_prompt_groups(&prompts, 100, 100, 1024);
        assert_eq!(groups.len(), 16);
        for g in &groups {
            assert_eq!(g.points.len(), 1);
            assert_eq!(g.points[0].2, LABEL_POSITIVE);
        }
    }

    #[test]
    fn negative_point_gets_label_zero() {
        let prompts = [Prompt::Point(PointPrompt {
            x: 5.0,
            y: 5.0,
            positive: false,
        })];
        let groups = split_prompt_groups(&prompts, 100, 100, 1024);
        assert_eq!(groups[0].points[0].2, LABEL_NEGATIVE);
    }

    #[test]
    fn encode_prompt_group_shapes_the_coord_and_label_tensors() {
        let group = PromptGroup {
            points: vec![
                (10.0, 20.0, LABEL_POSITIVE),
                (30.0, 40.0, LABEL_NEGATIVE),
            ],
        };
        let (coords, labels) = encode_prompt_group(&group);
        assert_eq!(coords, vec![10.0, 20.0, 30.0, 40.0]);
        assert_eq!(labels, vec![LABEL_POSITIVE, LABEL_NEGATIVE]);
    }
}
