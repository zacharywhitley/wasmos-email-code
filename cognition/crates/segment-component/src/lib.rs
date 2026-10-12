// Semantic-segmentation guest.  Exports `tegmentum:ai/segment`,
// imports `tegmentum:ai/inference`.
//
// Reference model family: SegFormer / DeepLabV3+.  Output shape
// `[N, C, H, W]` per-class logits; argmax across C gives the
// per-pixel class map; one bitmap per label class > threshold.
//
// SAM / SAM-2 (prompt-driven, two-graph resource-based) lives in
// the sibling `segment-sam2-component`.  The `plan.rs` routing
// table's SAM-2 sub-branch points at that crate; the semantic-
// seg default branch points here.
//
// Pipeline:
//   1. decode encoded image bytes to RGB8
//   2. bilinear resize to model input size (defaults to the
//      graph schema, or 512x512 as a family fallback)
//   3. ImageNet mean/std normalise + CHW pack
//   4. `inf::load(MODEL_NAME)` → `inf::invoke("default", ...)`
//   5. per-class argmax on `[N, C, H, W]` → labels + per-class
//      bitmap masks, upsampled back to source resolution
//   6. filter by `score-threshold`
//   7. re-emit each mask in the caller-requested format
//      (bitmap default; RLE / polygon are follow-ups)

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "segmenter",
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
    BitmapMask, Guest, Image, ImageFormat, Mask, MaskFormat, PointCoord, Prompt, RleMask,
    SegmentError, SegmentOptions, SegmentResult, TensorMask,
};
use bindings::tegmentum::ai::inference::{
    self as inf, Dim, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

const MODEL_NAME: &str = "segment";
const INPUT_TENSOR_NAME: &str = "pixel_values";
const OUTPUT_TENSOR_NAME: &str = "logits";
const DEFAULT_TARGET_SIZE: u32 = 512;

const MEAN_R: f32 = 0.485;
const MEAN_G: f32 = 0.456;
const MEAN_B: f32 = 0.406;
const STD_R: f32 = 0.229;
const STD_G: f32 = 0.224;
const STD_B: f32 = 0.225;

const DEFAULT_SCORE_THRESHOLD: f32 = 0.5;

/// Douglas-Peucker tolerance applied to every emitted polygon
/// ring.  1.0 pixel drops the collinear midpoints from a Moore-
/// neighbor walk (a 3×3 square's 8-point boundary reduces to
/// its 4 corners) without visibly changing the ring at pixel
/// resolution.  Callers that want a coarser simplification can
/// build a follow-up WIT extension (`polygon-simplify-epsilon`
/// on `segment-options`) — today's shape ships one universal
/// tolerance.
const POLYGON_SIMPLIFY_EPSILON: f32 = 1.0;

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
    if let Some(o) = options {
        if !o.prompts.is_empty() {
            // Prompts (point / box / grid) are a SAM-family feature —
            // this crate handles semantic-seg (SegFormer / DeepLabV3+ /
            // Mask2Former).  Route SAM cards to `segment-sam2-component`
            // via the plan.rs sub-branch.
            return Err(SegmentError::Unsupported(
                "prompts unsupported by segment-component (SegFormer/DeepLabV3+ family); use segment-sam2-component for SAM-family prompt encoding"
                    .into(),
            ));
        }
        let _ = o.mask_format;
    }
    let score_threshold = options
        .and_then(|o| o.score_threshold)
        .unwrap_or(DEFAULT_SCORE_THRESHOLD);
    let mask_format = options
        .and_then(|o| o.mask_format)
        .unwrap_or(MaskFormat::Bitmap);
    let _prompts_ignored: &[Prompt] = &[];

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

    let input_tensor = NamedTensor {
        name: INPUT_TENSOR_NAME.into(),
        value: Tensor {
            shape: vec![1, 3, th, tw],
            data: TensorData::Float32(chw),
        },
    };

    let outputs = inf::invoke(&model, "default", &[input_tensor]).map_err(|e| {
        SegmentError::InferenceFailed(format!(
            "invoke('default') failed: {}",
            err_display(&e)
        ))
    })?;

    let (raw, shape) = take_f32_by_name(&outputs, OUTPUT_TENSOR_NAME)?;
    // SegFormer / DeepLabV3+ produce `[N, C, H, W]`.
    if shape.len() != 4 || shape[0] != 1 {
        return Err(SegmentError::InferenceFailed(format!(
            "unexpected segment output shape {shape:?}; expected [1, C, H, W]"
        )));
    }
    let num_classes = shape[1] as usize;
    let logit_h = shape[2] as usize;
    let logit_w = shape[3] as usize;

    let labels = load_labels(&model).unwrap_or_default();

    // argmax across C for each pixel — cheaper than a full softmax
    // when only the top class per pixel matters.  Also record the
    // top-class score for the score-threshold filter (softmax so
    // scores are comparable across classes).
    let mut top_class = vec![0usize; logit_h * logit_w];
    let mut top_softmax = vec![0f32; logit_h * logit_w];
    for i in 0..logit_h * logit_w {
        // Softmax over the C logits at this pixel.
        let mut max_l = f32::NEG_INFINITY;
        for c in 0..num_classes {
            let v = raw[c * logit_h * logit_w + i];
            if v > max_l {
                max_l = v;
            }
        }
        let mut denom = 0f32;
        let mut best_c = 0usize;
        let mut best_p = 0f32;
        for c in 0..num_classes {
            let v = raw[c * logit_h * logit_w + i];
            let e = (v - max_l).exp();
            denom += e;
        }
        for c in 0..num_classes {
            let v = raw[c * logit_h * logit_w + i];
            let p = (v - max_l).exp() / denom;
            if p > best_p {
                best_p = p;
                best_c = c;
            }
        }
        top_class[i] = best_c;
        top_softmax[i] = best_p;
    }

    // Per-class bitmap masks upsampled to source resolution.
    let mut out = Vec::new();
    for c in 0..num_classes {
        // Skip a background class 0 by convention — most semantic-
        // seg heads use index 0 as "background" / "unlabeled".
        if c == 0 {
            continue;
        }
        let mut count = 0usize;
        let mut score_sum = 0f32;
        for i in 0..logit_h * logit_w {
            if top_class[i] == c {
                count += 1;
                score_sum += top_softmax[i];
            }
        }
        if count == 0 {
            continue;
        }
        let mean_score = score_sum / count as f32;
        if mean_score < score_threshold {
            continue;
        }

        // Upsample the class-c bitmap from logit_res → source_res
        // via nearest-neighbour.  Bilinear upsampling of a binary
        // mask can introduce fractional boundaries; nearest keeps
        // the mask crisp.
        let mask_bitmap = upsample_class_mask_nearest(
            &top_class,
            logit_w,
            logit_h,
            c,
            decoded.width,
            decoded.height,
        );

        let label = labels
            .get(c)
            .cloned()
            .unwrap_or_else(|| format!("class-{c}"));
        let mask = emit_mask(mask_bitmap, decoded.width, decoded.height, mask_format);
        out.push(SegmentResult {
            label: Some(label),
            score: Some(mean_score),
            mask,
        });
    }
    Ok(out)
}

fn discover_target_size(model: &inf::Model) -> u32 {
    let Some(schema) = model.schema("default".into()) else {
        return DEFAULT_TARGET_SIZE;
    };
    let Some(input) = schema.inputs.iter().find(|s| s.name == INPUT_TENSOR_NAME)
    else {
        return DEFAULT_TARGET_SIZE;
    };
    if input.shape.len() != 4 {
        return DEFAULT_TARGET_SIZE;
    }
    match (&input.shape[2], &input.shape[3]) {
        (Dim::Fixed(h), Dim::Fixed(w)) if h == w => *h,
        _ => DEFAULT_TARGET_SIZE,
    }
}

fn load_labels(model: &inf::Model) -> Option<Vec<String>> {
    let bytes = model.metadata("labels.json")?;
    let vals: Vec<String> = serde_json::from_slice(&bytes).ok()?;
    Some(vals)
}

fn upsample_class_mask_nearest(
    top_class: &[usize],
    logit_w: usize,
    logit_h: usize,
    target_class: usize,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let mut out = vec![0u8; (dst_w * dst_h) as usize];
    let scale_x = logit_w as f32 / dst_w as f32;
    let scale_y = logit_h as f32 / dst_h as f32;
    for y in 0..dst_h {
        let sy = ((y as f32 + 0.5) * scale_y).floor() as usize;
        let sy = sy.min(logit_h - 1);
        for x in 0..dst_w {
            let sx = ((x as f32 + 0.5) * scale_x).floor() as usize;
            let sx = sx.min(logit_w - 1);
            let idx = sy * logit_w + sx;
            if top_class[idx] == target_class {
                out[(y * dst_w + x) as usize] = 1;
            }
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
            // 0/1 → 0.0/1.0 as f32 LE bytes.
            let mut data = Vec::with_capacity(bitmap.len() * 4);
            for b in bitmap {
                let v: f32 = if b != 0 { 1.0 } else { 0.0 };
                data.extend_from_slice(&v.to_le_bytes());
            }
            Mask::Tensor(TensorMask {
                data,
                width,
                height,
            })
        }
        MaskFormat::Polygon => {
            // Suzuki-Abe-family two-pass tracing (outer + hole),
            // paired per instance.  Rings pass through a
            // Douglas-Peucker simplification with epsilon =
            // 1.0 pixel to drop collinear midpoints from the
            // Moore-neighbor walk while preserving corners.
            let rings = trace_polygon_rings(&bitmap, width, height)
                .into_iter()
                .map(|r| simplify_ring_douglas_peucker(&r, POLYGON_SIMPLIFY_EPSILON))
                .collect();
            Mask::Polygon(rings)
        }
    }
}

/// Trace outer + hole rings, paired per-instance in COCO
/// convention (outer ring of instance A, then A's holes, then
/// outer ring of instance B, then B's holes, …).
///
/// Two-pass Suzuki-Abe-family shape:
///
///   Pass 1 — outer contours + component labeling.  Moore-
///   neighbor trace on the foreground bitmap; each 4-connected
///   component gets a monotonic label written into a
///   per-pixel `labels` array (0 = background, 1..N = component
///   index).  The label array is what pass 2 uses to attribute
///   each hole to its containing outer.
///
///   Pass 2 — hole contours + containment attribution.  Flood-
///   fill the background from the image border via
///   `compute_outside_region`; any 0-pixel NOT in that set is a
///   hole.  Trace each hole via Moore-neighbor; look at any
///   foreground 4-neighbor of the hole's leftmost-topmost pixel
///   — its component label names the containing outer.
///
///   Assembly.  Emit outer ring of component 1, then every hole
///   whose containing-outer label is 1, then outer of component
///   2, then its holes, and so on.  Consumers parsing the
///   returned flat `list<list<point-coord>>` under COCO
///   convention find each outer paired immediately with its
///   holes.
///
/// Boundary coordinates are pixel-space (top-left origin), matching
/// the WIT `point-coord` documentation.
fn trace_polygon_rings(bitmap: &[u8], width: u32, height: u32) -> Vec<Vec<PointCoord>> {
    let w = width as i32;
    let h = height as i32;
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let dx: [i32; 8] = [1, 1, 0, -1, -1, -1, 0, 1];
    let dy: [i32; 8] = [0, 1, 1, 1, 0, -1, -1, -1];

    let is_foreground = |x: i32, y: i32| -> bool {
        x >= 0
            && x < w
            && y >= 0
            && y < h
            && bitmap[(y * w + x) as usize] != 0
    };

    // Pass 1 — outer rings + component labels.
    let mut labels: Vec<u32> = vec![0; (width * height) as usize];
    let mut outers: Vec<Vec<PointCoord>> = Vec::new();
    let mut next_label: u32 = 0;
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            if labels[idx] != 0 || bitmap[idx] == 0 {
                continue;
            }
            next_label += 1;
            let ring = trace_one_ring(w, h, x, y, &dx, &dy, &is_foreground);
            outers.push(ring);
            label_component(&mut labels, w, h, x, y, next_label, &is_foreground);
        }
    }

    // Pass 2 — hole rings, attributed by containing-outer label.
    let outside = compute_outside_region(bitmap, w, h);
    let is_hole = |x: i32, y: i32| -> bool {
        if !(x >= 0 && x < w && y >= 0 && y < h) {
            return false;
        }
        let idx = (y * w + x) as usize;
        bitmap[idx] == 0 && !outside[idx]
    };
    let mut hole_visited = vec![false; (width * height) as usize];
    // `holes_by_outer[i]` collects the holes attributed to outer
    // (component label i + 1).
    let mut holes_by_outer: Vec<Vec<Vec<PointCoord>>> =
        (0..outers.len()).map(|_| Vec::new()).collect();
    let mut orphan_holes: Vec<Vec<PointCoord>> = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            if hole_visited[idx] || !is_hole(x, y) {
                continue;
            }
            let ring = trace_one_ring(w, h, x, y, &dx, &dy, &is_hole);
            let owning = neighbor_component_label(&labels, w, h, x, y);
            flood_fill_bitmap_visited(&mut hole_visited, w, h, x, y, &is_hole);
            if owning == 0 || (owning as usize) > outers.len() {
                orphan_holes.push(ring); // shouldn't happen; guard
            } else {
                holes_by_outer[(owning - 1) as usize].push(ring);
            }
        }
    }

    // Assembly — outer + its holes, per component, in scan order.
    let mut rings: Vec<Vec<PointCoord>> = Vec::with_capacity(
        outers.len() + holes_by_outer.iter().map(|v| v.len()).sum::<usize>(),
    );
    for (outer, holes) in outers.into_iter().zip(holes_by_outer.into_iter()) {
        rings.push(outer);
        for hole in holes {
            rings.push(hole);
        }
    }
    // Any orphan holes (defensive; the algorithm shouldn't produce
    // them) are emitted at the end so the WIT return stays a
    // valid `list<list<point-coord>>`.
    rings.extend(orphan_holes);
    rings
}

/// Flood-fill (4-connected) starting at `(seed_x, seed_y)` over
/// every foreground pixel, writing `label` into the labels array.
/// Companion to [`flood_fill_bitmap_visited`] that emits a
/// component index rather than a visited flag.
fn label_component(
    labels: &mut [u32],
    w: i32,
    h: i32,
    seed_x: i32,
    seed_y: i32,
    label: u32,
    is_on: &impl Fn(i32, i32) -> bool,
) {
    let mut stack: Vec<(i32, i32)> = Vec::with_capacity(64);
    stack.push((seed_x, seed_y));
    while let Some((x, y)) = stack.pop() {
        if x < 0 || x >= w || y < 0 || y >= h {
            continue;
        }
        let idx = (y * w + x) as usize;
        if labels[idx] != 0 || !is_on(x, y) {
            continue;
        }
        labels[idx] = label;
        stack.push((x + 1, y));
        stack.push((x - 1, y));
        stack.push((x, y + 1));
        stack.push((x, y - 1));
    }
}

/// Douglas-Peucker (1973) ring simplification.  Recursively finds
/// the point with maximum perpendicular distance from the chord
/// between the current endpoints; keeps it (and recurses on the
/// two halves) when that distance exceeds `epsilon`, drops it
/// otherwise.
///
/// The input is a closed ring — this function treats it as an
/// open polyline anchored at index 0 and (`n - 1`) and emits
/// the simplified subset in original order.  A caller consuming
/// the ring closes it by re-appending the first vertex.
///
/// Rings shorter than 3 vertices pass through unchanged.  A ring
/// of exactly 2 vertices with zero perpendicular distance
/// collapses to one; a caller reading such a degenerate ring
/// handles it the same as a single-pixel component.
fn simplify_ring_douglas_peucker(
    ring: &[PointCoord],
    epsilon: f32,
) -> Vec<PointCoord> {
    let n = ring.len();
    if n <= 2 || epsilon <= 0.0 {
        return ring.to_vec();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    dp_recurse(ring, 0, n - 1, epsilon, &mut keep);
    ring.iter()
        .zip(keep.iter())
        .filter_map(|(p, k)| if *k { Some(*p) } else { None })
        .collect()
}

fn dp_recurse(
    ring: &[PointCoord],
    lo: usize,
    hi: usize,
    epsilon: f32,
    keep: &mut [bool],
) {
    if hi <= lo + 1 {
        return;
    }
    let (idx, max_dist) = farthest_from_chord(ring, lo, hi);
    if max_dist > epsilon {
        keep[idx] = true;
        dp_recurse(ring, lo, idx, epsilon, keep);
        dp_recurse(ring, idx, hi, epsilon, keep);
    }
}

/// Perpendicular distance from every interior point of
/// `ring[lo..=hi]` to the chord `(ring[lo], ring[hi])`.  Returns
/// the (index-in-ring, distance) of the farthest interior point.
/// Handles degenerate chords (`lo == hi` or coincident endpoints)
/// by returning `(lo + 1, 0.0)`.
fn farthest_from_chord(ring: &[PointCoord], lo: usize, hi: usize) -> (usize, f32) {
    if hi <= lo + 1 {
        return (lo, 0.0);
    }
    let ax = ring[lo].x;
    let ay = ring[lo].y;
    let bx = ring[hi].x;
    let by = ring[hi].y;
    let dx = bx - ax;
    let dy = by - ay;
    let chord_len_sq = dx * dx + dy * dy;
    let mut best_idx = lo + 1;
    let mut best_dist = 0.0f32;
    for i in (lo + 1)..hi {
        let px = ring[i].x;
        let py = ring[i].y;
        let d = if chord_len_sq > 0.0 {
            // Perpendicular distance from (px, py) to the
            // infinite line through (ax, ay) — (bx, by).
            let cross = dx * (py - ay) - dy * (px - ax);
            cross.abs() / chord_len_sq.sqrt()
        } else {
            // Coincident endpoints — fall back to euclidean
            // distance from (ax, ay).
            let ex = px - ax;
            let ey = py - ay;
            (ex * ex + ey * ey).sqrt()
        };
        if d > best_dist {
            best_dist = d;
            best_idx = i;
        }
    }
    (best_idx, best_dist)
}

/// Return the component label of any 4-connected foreground
/// neighbor of `(hole_x, hole_y)`.  A hole is by definition
/// surrounded by foreground, so at least one 4-neighbor is a
/// foreground pixel; its label identifies the containing outer.
/// Returns 0 when no such neighbor exists (defensive; the caller
/// treats this as an orphan hole).
fn neighbor_component_label(labels: &[u32], w: i32, h: i32, hole_x: i32, hole_y: i32) -> u32 {
    let deltas: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    for (dx, dy) in deltas {
        let nx = hole_x + dx;
        let ny = hole_y + dy;
        if nx < 0 || nx >= w || ny < 0 || ny >= h {
            continue;
        }
        let l = labels[(ny * w + nx) as usize];
        if l != 0 {
            return l;
        }
    }
    0
}

/// Flood-fill from every border pixel over the 0-region — the
/// pixels marked `true` in the return are the background pixels
/// that reach the image border via 4-connectivity.  Everything
/// that's 0 and NOT here is a hole.
fn compute_outside_region(bitmap: &[u8], w: i32, h: i32) -> Vec<bool> {
    let mut outside = vec![false; (w * h) as usize];
    let mut stack: Vec<(i32, i32)> = Vec::new();
    // Seed from every border pixel that's background.
    for x in 0..w {
        stack.push((x, 0));
        stack.push((x, h - 1));
    }
    for y in 0..h {
        stack.push((0, y));
        stack.push((w - 1, y));
    }
    while let Some((x, y)) = stack.pop() {
        if x < 0 || x >= w || y < 0 || y >= h {
            continue;
        }
        let idx = (y * w + x) as usize;
        if outside[idx] || bitmap[idx] != 0 {
            continue;
        }
        outside[idx] = true;
        stack.push((x + 1, y));
        stack.push((x - 1, y));
        stack.push((x, y + 1));
        stack.push((x, y - 1));
    }
    outside
}

fn trace_one_ring(
    w: i32,
    h: i32,
    start_x: i32,
    start_y: i32,
    dx: &[i32; 8],
    dy: &[i32; 8],
    is_on: &impl Fn(i32, i32) -> bool,
) -> Vec<PointCoord> {
    // For the starting leftmost-topmost pixel, the neighbour due
    // west is always off — start looking east.
    let mut cx = start_x;
    let mut cy = start_y;
    let mut prev_dir: usize = 6; // treat as "we arrived from the north"
    let mut ring: Vec<PointCoord> = Vec::new();
    let mut first_move: Option<(i32, i32, usize)> = None;
    let max_len = (w * h * 2) as usize;
    loop {
        ring.push(PointCoord {
            x: cx as f32,
            y: cy as f32,
        });
        // Sweep the 8 neighbours starting from prev_dir+6 (i.e.
        // 90° counterclockwise from the direction we came from —
        // this is the Radial / Moore-neighbor sweep).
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
            // Isolated single-pixel component.  Return the single
            // pixel as a degenerate ring.
            break;
        };
        // Jacob's termination — arriving back at start via the
        // same first-move direction ends the ring.
        if let Some(fm) = first_move {
            if fm == (nx, ny, dir) && cx == start_x && cy == start_y {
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
    ring
}

/// Flood-fill (4-connected) from `(seed_x, seed_y)` over every
/// pixel satisfying `is_on`, marking `visited` as true.  Shared
/// helper for both the outer-component pass (`is_on = foreground`)
/// and the hole pass (`is_on = hole`).
fn flood_fill_bitmap_visited(
    visited: &mut [bool],
    w: i32,
    h: i32,
    seed_x: i32,
    seed_y: i32,
    is_on: &impl Fn(i32, i32) -> bool,
) {
    let mut stack: Vec<(i32, i32)> = Vec::with_capacity(64);
    stack.push((seed_x, seed_y));
    while let Some((x, y)) = stack.pop() {
        if x < 0 || x >= w || y < 0 || y >= h {
            continue;
        }
        let idx = (y * w + x) as usize;
        if visited[idx] || !is_on(x, y) {
            continue;
        }
        visited[idx] = true;
        stack.push((x + 1, y));
        stack.push((x - 1, y));
        stack.push((x, y + 1));
        stack.push((x, y - 1));
    }
}

/// COCO uncompressed-RLE encoding — the shape pycocotools's
/// `maskUtils.frPyObjects` consumes directly.
///
/// Traversal is **column-major** (Fortran order) — COCO's
/// convention.  The output is a sequence of `u32` run lengths
/// (little-endian), alternating between 0-runs and 1-runs, and
/// always starts with a 0-run (a value of 0 when the first
/// pixel is foreground).  A COCO-format detection JSON's `size`
/// field pairs with these counts as `[height, width]`.
///
/// Example: 2×2 mask with only (0, 0) = 1 (col-major traversal
/// visits (0,0), (0,1), (1,0), (1,1)):
///
/// ```text
/// runs = [0, 1, 3]        (0 leading zeros, one 1, three 0s)
/// ```
///
/// Empty bitmap → `[]` (a valid empty-RLE).
fn encode_rle_coco(bitmap: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || bitmap.len() != w * h {
        return Vec::new();
    }
    let mut runs: Vec<u32> = Vec::new();
    let mut current: u8 = 0; // COCO convention: first run counts leading 0s.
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
mod polygon_tests {
    use super::*;

    fn coords(ring: &[PointCoord]) -> Vec<(u32, u32)> {
        ring.iter().map(|p| (p.x as u32, p.y as u32)).collect()
    }

    #[test]
    fn empty_bitmap_yields_no_rings() {
        let bitmap = vec![0u8; 4 * 4];
        assert!(trace_polygon_rings(&bitmap, 4, 4).is_empty());
    }

    #[test]
    fn single_pixel_component_yields_one_ring_of_one_point() {
        let mut bitmap = vec![0u8; 4 * 4];
        bitmap[1 * 4 + 1] = 1;
        let rings = trace_polygon_rings(&bitmap, 4, 4);
        assert_eq!(rings.len(), 1);
        assert_eq!(coords(&rings[0]), vec![(1, 1)]);
    }

    #[test]
    fn two_disjoint_components_yield_two_rings() {
        // 5x5 with two 1-pixel components diagonally opposite.
        //   . . . . .
        //   . 1 . . .
        //   . . . . .
        //   . . . 1 .
        //   . . . . .
        let w: u32 = 5;
        let h: u32 = 5;
        let mut bitmap = vec![0u8; (w * h) as usize];
        bitmap[(1 * w + 1) as usize] = 1;
        bitmap[(3 * w + 3) as usize] = 1;
        let rings = trace_polygon_rings(&bitmap, w, h);
        assert_eq!(rings.len(), 2);
        assert_eq!(coords(&rings[0]), vec![(1, 1)]);
        assert_eq!(coords(&rings[1]), vec![(3, 3)]);
    }

    #[test]
    fn solid_square_yields_ring_around_perimeter() {
        // 5x5 with a 3x3 filled square at (1, 1)..(3, 3).
        let w: u32 = 5;
        let h: u32 = 5;
        let mut bitmap = vec![0u8; (w * h) as usize];
        for y in 1..4 {
            for x in 1..4 {
                bitmap[(y * w + x) as usize] = 1;
            }
        }
        let rings = trace_polygon_rings(&bitmap, w, h);
        assert_eq!(rings.len(), 1);
        // Ring must include every perimeter pixel of the 3x3
        // square; interior pixel (2, 2) should not appear.
        let pts = coords(&rings[0]);
        let unique: std::collections::HashSet<(u32, u32)> = pts.iter().copied().collect();
        // 8 perimeter pixels; ring may revisit some so length >= 8.
        assert!(pts.len() >= 8, "ring too short: {pts:?}");
        assert!(unique.contains(&(1, 1)));
        assert!(unique.contains(&(3, 3)));
        assert!(unique.contains(&(1, 3)));
        assert!(unique.contains(&(3, 1)));
        // Interior pixel not part of boundary.
        assert!(!unique.contains(&(2, 2)));
    }

    #[test]
    fn flood_fill_visits_only_connected_component() {
        let w: i32 = 5;
        let h: i32 = 5;
        let mut bitmap = vec![0u8; (w * h) as usize];
        for y in 0..3 {
            for x in 0..3 {
                bitmap[(y * w + x) as usize] = 1;
            }
        }
        // Detached pixel — must not be filled.
        bitmap[(4 * w + 4) as usize] = 1;

        let mut visited = vec![false; (w * h) as usize];
        let is_fg = |x: i32, y: i32| -> bool {
            x >= 0
                && x < w
                && y >= 0
                && y < h
                && bitmap[(y * w + x) as usize] != 0
        };
        flood_fill_bitmap_visited(&mut visited, w, h, 0, 0, &is_fg);
        for y in 0..3 {
            for x in 0..3 {
                assert!(
                    visited[(y * w + x) as usize],
                    "expected component pixel ({x},{y}) to be visited"
                );
            }
        }
        assert!(!visited[(4 * w + 4) as usize]);
    }

    #[test]
    fn ring_with_hole_yields_outer_plus_hole_rings() {
        // 7x7 with a 5x5 ring of foreground around a 3x3 hole
        // of background at (1,1)..(5,5); interior (2,2)..(4,4)
        // is 0.
        //
        //   . . . . . . .
        //   . 1 1 1 1 1 .
        //   . 1 0 0 0 1 .
        //   . 1 0 0 0 1 .
        //   . 1 0 0 0 1 .
        //   . 1 1 1 1 1 .
        //   . . . . . . .
        let w: u32 = 7;
        let h: u32 = 7;
        let mut bitmap = vec![0u8; (w * h) as usize];
        for y in 1..6 {
            for x in 1..6 {
                if y == 1 || y == 5 || x == 1 || x == 5 {
                    bitmap[(y * w + x) as usize] = 1;
                }
            }
        }
        let rings = trace_polygon_rings(&bitmap, w, h);
        // One outer + one hole = two rings.
        assert_eq!(rings.len(), 2, "expected 2 rings (outer + hole), got {}", rings.len());
        let outer = &rings[0];
        let hole = &rings[1];
        let outer_pts: std::collections::HashSet<(u32, u32)> =
            outer.iter().map(|p| (p.x as u32, p.y as u32)).collect();
        let hole_pts: std::collections::HashSet<(u32, u32)> =
            hole.iter().map(|p| (p.x as u32, p.y as u32)).collect();
        // Outer ring visits the four foreground corners.
        assert!(outer_pts.contains(&(1, 1)));
        assert!(outer_pts.contains(&(5, 1)));
        assert!(outer_pts.contains(&(1, 5)));
        assert!(outer_pts.contains(&(5, 5)));
        // Hole ring visits the interior 0-pixels.
        assert!(hole_pts.contains(&(2, 2)));
        assert!(hole_pts.contains(&(4, 4)));
        // The border 0-pixels (connected to the image edge) are
        // NOT part of any ring.
        assert!(!hole_pts.contains(&(0, 0)));
        assert!(!hole_pts.contains(&(6, 6)));
    }

    #[test]
    fn coco_rle_empty_bitmap_returns_empty_bytes() {
        // All-zero mask encodes to a single run — one u32 with
        // the full pixel count.
        let bitmap = vec![0u8; 4 * 4];
        let rle = encode_rle_coco(&bitmap, 4, 4);
        assert_eq!(rle, 16u32.to_le_bytes().to_vec());
    }

    #[test]
    fn coco_rle_single_pixel_at_origin_matches_reference() {
        // 2x2 mask with only (0, 0) = 1.
        // Column-major traversal visits (col 0, row 0), (col 0,
        // row 1), (col 1, row 0), (col 1, row 1) — indices
        // (0,0), (0,1), (1,0), (1,1) with (0,0) = 1.
        // Values: 1, 0, 0, 0 → runs = [0, 1, 3].
        let mut bitmap = vec![0u8; 2 * 2];
        bitmap[0] = 1; // (0, 0)
        let rle = encode_rle_coco(&bitmap, 2, 2);
        let expected: Vec<u8> = [0u32, 1, 3]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert_eq!(rle, expected);
    }

    #[test]
    fn coco_rle_full_column_matches_reference() {
        // 2x2 mask with column 0 (both rows) = 1.
        // Column-major traversal visits (0,0)=1, (0,1)=1, (1,0)=0,
        // (1,1)=0 → values 1, 1, 0, 0 → runs = [0, 2, 2].
        let mut bitmap = vec![0u8; 2 * 2];
        bitmap[0] = 1; // (0, 0)
        bitmap[2] = 1; // (0, 1)
        let rle = encode_rle_coco(&bitmap, 2, 2);
        let expected: Vec<u8> = [0u32, 2, 2]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert_eq!(rle, expected);
    }

    #[test]
    fn coco_rle_full_bitmap_matches_reference() {
        // All 1s → runs = [0, w*h].
        let bitmap = vec![1u8; 3 * 3];
        let rle = encode_rle_coco(&bitmap, 3, 3);
        let expected: Vec<u8> = [0u32, 9]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert_eq!(rle, expected);
    }

    #[test]
    fn two_components_one_with_hole_pair_correctly() {
        // 11x5 with:
        //   component A: 3x3 hollow ring at columns 1..4 (rows 1..4), interior (2, 2) = 0
        //   component B: 3x3 solid square at columns 6..9 (rows 1..4)
        //
        // Expected COCO-pair order in the flat return:
        //   [outer-A, hole-of-A, outer-B]
        // — NOT [outer-A, outer-B, hole-of-A] (the pre-pairing shape).
        let w: u32 = 11;
        let h: u32 = 5;
        let mut bitmap = vec![0u8; (w * h) as usize];
        // Component A — 3x3 hollow ring with a 1x1 hole at (2, 2)
        for y in 1..4 {
            for x in 1..4 {
                if !(x == 2 && y == 2) {
                    bitmap[(y * w + x) as usize] = 1;
                }
            }
        }
        // Component B — 3x3 solid square
        for y in 1..4 {
            for x in 6..9 {
                bitmap[(y * w + x) as usize] = 1;
            }
        }
        let rings = trace_polygon_rings(&bitmap, w, h);
        // Two components + one hole = three rings total.
        assert_eq!(rings.len(), 3, "expected 3 rings, got {}", rings.len());

        let pts: Vec<std::collections::HashSet<(u32, u32)>> = rings
            .iter()
            .map(|r| r.iter().map(|p| (p.x as u32, p.y as u32)).collect())
            .collect();

        // Ring 0 must be component A's outer — starts at
        // leftmost-topmost pixel (1, 1).
        assert!(pts[0].contains(&(1, 1)), "ring 0 should be A's outer");
        // Ring 1 must be A's hole — contains (2, 2).
        assert!(pts[1].contains(&(2, 2)), "ring 1 should be A's hole");
        // Ring 2 must be component B's outer — starts at (6, 1).
        assert!(pts[2].contains(&(6, 1)), "ring 2 should be B's outer");
        // Component B has NO holes, so ring 2 must not contain
        // any pixel of the (2, 2) area.
        assert!(!pts[2].contains(&(2, 2)));
    }

    fn ring_xy(r: &[PointCoord]) -> Vec<(f32, f32)> {
        r.iter().map(|p| (p.x, p.y)).collect()
    }

    #[test]
    fn douglas_peucker_preserves_short_rings() {
        let empty: Vec<PointCoord> = Vec::new();
        assert!(simplify_ring_douglas_peucker(&empty, 1.0).is_empty());
        let one = vec![PointCoord { x: 3.0, y: 5.0 }];
        assert_eq!(ring_xy(&simplify_ring_douglas_peucker(&one, 1.0)), vec![(3.0, 5.0)]);
        // A 2-point ring passes through — endpoints both marked kept.
        let two = vec![
            PointCoord { x: 0.0, y: 0.0 },
            PointCoord { x: 4.0, y: 0.0 },
        ];
        assert_eq!(
            ring_xy(&simplify_ring_douglas_peucker(&two, 1.0)),
            vec![(0.0, 0.0), (4.0, 0.0)]
        );
    }

    #[test]
    fn douglas_peucker_drops_collinear_midpoints() {
        // Straight horizontal walk (0, 0) → (1, 0) → (2, 0) →
        // (3, 0) → (4, 0).  Every interior point is on the chord;
        // DP with eps > 0 drops all of them.
        let ring: Vec<PointCoord> = (0..5)
            .map(|x| PointCoord {
                x: x as f32,
                y: 0.0,
            })
            .collect();
        let simplified = simplify_ring_douglas_peucker(&ring, 0.1);
        assert_eq!(simplified.len(), 2);
        assert_eq!(simplified[0].x, 0.0);
        assert_eq!(simplified[1].x, 4.0);
    }

    #[test]
    fn douglas_peucker_keeps_off_chord_vertex() {
        // Three-point ring with a right-angle vertex — the middle
        // point is 1.0 away from the chord, so eps=0.5 keeps it
        // but eps=2.0 drops it.
        let ring = vec![
            PointCoord { x: 0.0, y: 0.0 },
            PointCoord { x: 2.0, y: 1.0 }, // 1.0 away from chord (0,0)-(4,0)
            PointCoord { x: 4.0, y: 0.0 },
        ];
        let keep = simplify_ring_douglas_peucker(&ring, 0.5);
        assert_eq!(keep.len(), 3);
        let drop = simplify_ring_douglas_peucker(&ring, 2.0);
        assert_eq!(drop.len(), 2);
    }

    #[test]
    fn douglas_peucker_reduces_boundary_walk_of_solid_square() {
        // A Moore-neighbor walk around a 3x3 filled square visits
        // ~8 boundary pixels — corners + edge midpoints.  DP with
        // eps=1.0 drops the collinear edge midpoints, leaving
        // roughly the four corners.
        let w: u32 = 5;
        let h: u32 = 5;
        let mut bitmap = vec![0u8; (w * h) as usize];
        for y in 1..4 {
            for x in 1..4 {
                bitmap[(y * w + x) as usize] = 1;
            }
        }
        let rings = trace_polygon_rings(&bitmap, w, h);
        assert_eq!(rings.len(), 1);
        let simplified = simplify_ring_douglas_peucker(&rings[0], 1.0);
        // At most 5 vertices (4 corners + termination), well
        // below the ~8 the Moore-neighbor walk emits.
        assert!(
            simplified.len() <= 5,
            "expected ≤5 vertices after DP, got {} ({:?})",
            simplified.len(),
            simplified
        );
        assert!(simplified.len() >= 3, "need at least a triangle");
    }

    #[test]
    fn solid_component_touching_border_produces_no_hole_rings() {
        // A 3x3 filled square in the top-left corner has no
        // enclosed background — the flood-fill from (0, 0) can't
        // even start because (0, 0) is foreground, but the border
        // pixels of columns 3..W and rows 3..H remain background
        // + reach the border on the right/bottom edges, so no
        // pixel qualifies as "hole".
        let w: u32 = 5;
        let h: u32 = 5;
        let mut bitmap = vec![0u8; (w * h) as usize];
        for y in 0..3 {
            for x in 0..3 {
                bitmap[(y * w + x) as usize] = 1;
            }
        }
        let rings = trace_polygon_rings(&bitmap, w, h);
        assert_eq!(rings.len(), 1, "expected 1 outer ring, got {}", rings.len());
    }
}
