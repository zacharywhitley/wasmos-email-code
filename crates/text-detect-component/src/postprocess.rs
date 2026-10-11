//! CRAFT heatmap → bounding-box postprocess.
//!
//! CRAFT emits two heatmaps per input image, each half the spatial
//! resolution of the encoder input:
//!
//!   * `region_score[y][x]`   — probability that pixel (x, y) is
//!                              inside a character region.
//!   * `affinity_score[y][x]` — probability that pixel (x, y) is
//!                              in the "glue" between two adjacent
//!                              characters of the same word.
//!
//! Extracting text-region bounding boxes is a three-step
//! algorithm (JaidedAI's `easyocr/craft_utils.py::getDetBoxes`):
//!
//!   1. **Threshold both heatmaps** to binary masks.  Region ≥
//!      `low_text` (loose — catches character bodies); affinity ≥
//!      `link_threshold` (which glues adjacent characters).
//!      Union: `combined = region_mask OR affinity_mask`.
//!   2. **Connected components** on `combined` via union-find.
//!      Each component is one word-shaped blob (characters +
//!      their affinity glue).
//!   3. **Filter + emit axis-aligned bboxes**: drop components
//!      whose area is below `min_area` (noise) or whose max
//!      `region_score` didn't exceed `text_threshold` (unconfident
//!      character prediction).  Emit `(x, y, w, h, max_score)` for
//!      each survivor.
//!
//! Scale-back to source image space: CRAFT's output is at half the
//! encoder-input resolution AND the encoder input is `ratio × source`
//! from the preprocess resize.  Downstream callers multiply
//! bbox coords by `2 / ratio` to recover source-space pixels.
//! [`postprocess`] returns heatmap-space coords + the scale
//! factor so the caller stays in control of coordinate spaces.

use alloc::vec;
use alloc::vec::Vec;
extern crate alloc;

/// Thresholding knobs.  Defaults match JaidedAI's CRAFT reference
/// (`text_threshold=0.7`, `low_text=0.4`, `link_threshold=0.4`);
/// `min_area=10` drops connected components smaller than 10
/// pixels as noise.
#[derive(Debug, Clone, Copy)]
pub struct PostprocessConfig {
    /// Minimum peak region_score for a component to qualify as
    /// a text region.  A component whose max region_score is
    /// below this gets dropped (unconfident character
    /// prediction).
    pub text_threshold: f32,
    /// Region-loose threshold used for the initial character
    /// mask.  Catches character bodies more permissively than
    /// `text_threshold`.
    pub low_text: f32,
    /// Affinity threshold used to glue adjacent characters into
    /// word-shaped connected components.
    pub link_threshold: f32,
    /// Minimum area (in heatmap pixels) for a component to
    /// survive.  Filters noise.
    pub min_area: u32,
}

impl PostprocessConfig {
    pub const CRAFT_DEFAULT: Self = Self {
        text_threshold: 0.7,
        low_text: 0.4,
        link_threshold: 0.4,
        min_area: 10,
    };
}

/// One extracted text region.  Coordinates are in HEATMAP space;
/// callers scale by `2 / preprocess_ratio` to recover source-image
/// pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeatmapBox {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Max `region_score` observed within this bounding box.
    /// Callers use this as the per-region confidence signal.
    pub score: f32,
}

/// Extract text-region bounding boxes from a pair of CRAFT
/// heatmaps.  Both `region` and `affinity` are row-major flat
/// arrays of length `width * height`.
///
/// Returns boxes in heatmap-space coordinates; the caller
/// multiplies `(x, y, width, height)` by `2 / preprocess_ratio`
/// to walk back to source-image space (CRAFT's output is
/// half-resolution; preprocess resize scales by `ratio`).
pub fn postprocess(
    region: &[f32],
    affinity: &[f32],
    width: u32,
    height: u32,
    cfg: &PostprocessConfig,
) -> Vec<HeatmapBox> {
    let hw = (width as usize) * (height as usize);
    if region.len() != hw || affinity.len() != hw {
        return Vec::new();
    }

    // Union-find over the pixel grid.  `parent[i]` points to the
    // representative pixel of i's component.  Two pixels are in
    // the same component iff `combined[i]` is true and one is
    // a 4-neighbor of the other.
    let mut parent: Vec<u32> = (0..hw as u32).collect();
    let mut rank: Vec<u8> = vec![0; hw];
    let combined: Vec<bool> = region
        .iter()
        .zip(affinity.iter())
        .map(|(r, a)| *r >= cfg.low_text || *a >= cfg.link_threshold)
        .collect();

    // 4-connected pass — union with left + up neighbors.
    for y in 0..height {
        for x in 0..width {
            let idx = (y as usize) * (width as usize) + x as usize;
            if !combined[idx] {
                continue;
            }
            if x > 0 {
                let left = idx - 1;
                if combined[left] {
                    union(&mut parent, &mut rank, idx as u32, left as u32);
                }
            }
            if y > 0 {
                let up = idx - width as usize;
                if combined[up] {
                    union(&mut parent, &mut rank, idx as u32, up as u32);
                }
            }
        }
    }

    // Bucket pixels by root — collect per-component pixel indices,
    // area, max region_score, and bounding-box extents.
    struct Component {
        min_x: u32,
        min_y: u32,
        max_x: u32,
        max_y: u32,
        area: u32,
        max_region: f32,
    }
    let sentinel = u32::MAX;
    let mut root_to_idx: Vec<u32> = vec![sentinel; hw]; // sparse root-idx → component-idx map
    let mut comps: Vec<Component> = Vec::new();

    for y in 0..height {
        for x in 0..width {
            let idx = (y as usize) * (width as usize) + x as usize;
            if !combined[idx] {
                continue;
            }
            let root = find(&mut parent, idx as u32) as usize;
            let comp_idx = if root_to_idx[root] == sentinel {
                let c = comps.len() as u32;
                root_to_idx[root] = c;
                comps.push(Component {
                    min_x: x,
                    min_y: y,
                    max_x: x,
                    max_y: y,
                    area: 0,
                    max_region: 0.0,
                });
                c as usize
            } else {
                root_to_idx[root] as usize
            };
            let c = &mut comps[comp_idx];
            c.min_x = c.min_x.min(x);
            c.min_y = c.min_y.min(y);
            c.max_x = c.max_x.max(x);
            c.max_y = c.max_y.max(y);
            c.area += 1;
            if region[idx] > c.max_region {
                c.max_region = region[idx];
            }
        }
    }

    // Filter by area + confidence + emit boxes.
    comps
        .into_iter()
        .filter(|c| c.area >= cfg.min_area && c.max_region >= cfg.text_threshold)
        .map(|c| HeatmapBox {
            x: c.min_x,
            y: c.min_y,
            width: c.max_x - c.min_x + 1,
            height: c.max_y - c.min_y + 1,
            score: c.max_region,
        })
        .collect()
}

/// Scale a heatmap-space bbox to source-image pixel coordinates.
/// Multiplies by `2 / preprocess_ratio`:
///   * `× 2` because CRAFT's output is at half the encoder-input
///     resolution.
///   * `÷ ratio` to undo the preprocess resize (source ×
///     `preprocess_ratio` = encoder input).
///
/// Clamps to `(0, source_width)` × `(0, source_height)` so a
/// slightly-out-of-bounds bbox from noisy heatmap doesn't propagate.
pub fn scale_to_source(
    bbox: &HeatmapBox,
    preprocess_ratio: f32,
    source_width: u32,
    source_height: u32,
) -> (f32, f32, f32, f32) {
    let inv = 2.0 / preprocess_ratio;
    let x = (bbox.x as f32) * inv;
    let y = (bbox.y as f32) * inv;
    let w = (bbox.width as f32) * inv;
    let h = (bbox.height as f32) * inv;
    let sx = (source_width as f32).max(0.0);
    let sy = (source_height as f32).max(0.0);
    let x = x.clamp(0.0, sx);
    let y = y.clamp(0.0, sy);
    let w = (w.min(sx - x)).max(0.0);
    let h = (h.min(sy - y)).max(0.0);
    (x, y, w, h)
}

// ── Union-find helpers ──────────────────────────────────────────

fn find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        let p = parent[x as usize];
        parent[x as usize] = parent[p as usize];
        x = parent[x as usize];
    }
    x
}

fn union(parent: &mut [u32], rank: &mut [u8], a: u32, b: u32) {
    let ra = find(parent, a);
    let rb = find(parent, b);
    if ra == rb {
        return;
    }
    let (ra_rank, rb_rank) = (rank[ra as usize], rank[rb as usize]);
    if ra_rank < rb_rank {
        parent[ra as usize] = rb;
    } else if ra_rank > rb_rank {
        parent[rb as usize] = ra;
    } else {
        parent[rb as usize] = ra;
        rank[ra as usize] = ra_rank + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Empty inputs return no boxes.
    #[test]
    fn empty_heatmaps_return_no_boxes() {
        let region = vec![0.0f32; 16];
        let affinity = vec![0.0f32; 16];
        let boxes = postprocess(&region, &affinity, 4, 4, &PostprocessConfig::CRAFT_DEFAULT);
        assert!(boxes.is_empty());
    }

    /// A single 3x3 hot region above threshold should surface as
    /// one bbox.
    #[test]
    fn single_hot_region_emits_one_box() {
        let width = 6u32;
        let height = 6u32;
        let mut region = vec![0.0f32; (width * height) as usize];
        // Set a 3x3 hot patch at (1, 2)..(4, 5)
        for y in 2..5 {
            for x in 1..4 {
                region[(y * width + x) as usize] = 0.9;
            }
        }
        let affinity = vec![0.0f32; region.len()];
        let boxes = postprocess(&region, &affinity, width, height, &PostprocessConfig {
            min_area: 5,
            ..PostprocessConfig::CRAFT_DEFAULT
        });
        assert_eq!(boxes.len(), 1);
        let b = boxes[0];
        assert_eq!(b.x, 1);
        assert_eq!(b.y, 2);
        assert_eq!(b.width, 3);
        assert_eq!(b.height, 3);
        assert!((b.score - 0.9).abs() < 1e-6);
    }

    /// Two disjoint hot regions surface as two separate boxes;
    /// affinity glue in between merges them into one.
    #[test]
    fn affinity_glue_merges_two_regions() {
        let width = 10u32;
        let height = 4u32;
        let hw = (width * height) as usize;
        let mut region = vec![0.0f32; hw];
        let mut affinity = vec![0.0f32; hw];
        // Region 1: (0,1)..(2,3)   Region 2: (7,1)..(9,3)
        for y in 1..3 {
            for x in 0..3 {
                region[(y * width + x) as usize] = 0.85;
            }
            for x in 7..10 {
                region[(y * width + x) as usize] = 0.85;
            }
            // Affinity: (3,1)..(6,3) glues them.
            for x in 3..7 {
                affinity[(y * width + x) as usize] = 0.5;
            }
        }
        let boxes = postprocess(
            &region,
            &affinity,
            width,
            height,
            &PostprocessConfig::CRAFT_DEFAULT,
        );
        assert_eq!(boxes.len(), 1, "affinity glue should merge — got {boxes:?}");
        assert_eq!(boxes[0].x, 0);
        assert_eq!(boxes[0].width, 10);
    }

    /// Two disjoint hot regions with NO affinity between them
    /// surface as two boxes.
    #[test]
    fn no_affinity_leaves_two_boxes() {
        let width = 10u32;
        let height = 4u32;
        let hw = (width * height) as usize;
        let mut region = vec![0.0f32; hw];
        let affinity = vec![0.0f32; hw];
        for y in 0..4 {
            for x in 0..3 {
                region[(y * width + x) as usize] = 0.85;
            }
            for x in 7..10 {
                region[(y * width + x) as usize] = 0.85;
            }
        }
        let boxes = postprocess(
            &region,
            &affinity,
            width,
            height,
            &PostprocessConfig::CRAFT_DEFAULT,
        );
        // Each region is 3×4 = 12 pixels, above default min_area=10.
        assert_eq!(boxes.len(), 2, "no affinity → two boxes; got {boxes:?}");
    }

    /// A hot region below `text_threshold` (max region_score) gets
    /// dropped even if its area passes.
    #[test]
    fn unconfident_region_is_dropped() {
        let width = 4u32;
        let height = 4u32;
        // Above low_text (0.4) but below text_threshold (0.7).
        let region = vec![0.5f32; (width * height) as usize];
        let affinity = vec![0.0f32; region.len()];
        let boxes = postprocess(&region, &affinity, width, height, &PostprocessConfig::CRAFT_DEFAULT);
        assert!(
            boxes.is_empty(),
            "component below text_threshold should drop; got {boxes:?}"
        );
    }

    /// Tiny regions (area < min_area) get filtered even at high
    /// confidence.
    #[test]
    fn tiny_regions_dropped_by_min_area() {
        let width = 4u32;
        let height = 4u32;
        let mut region = vec![0.0f32; (width * height) as usize];
        // Single hot pixel — area 1.
        region[(1 * width + 1) as usize] = 0.9;
        let affinity = vec![0.0f32; region.len()];
        let boxes = postprocess(&region, &affinity, width, height, &PostprocessConfig::CRAFT_DEFAULT);
        assert!(boxes.is_empty(), "area=1 < min_area=10 should drop");
    }

    #[test]
    fn scale_to_source_undoes_preprocess_ratio_and_half_res() {
        // Heatmap-space bbox at (10, 5) size 20x8.
        // preprocess_ratio = 0.5 (source 2x bigger than encoder input).
        // Encoder input = heatmap × 2.  Source = encoder input / 0.5 = ×2.
        // So bbox in source-space = heatmap coords × 2 / 0.5 = ×4.
        let bbox = HeatmapBox { x: 10, y: 5, width: 20, height: 8, score: 0.9 };
        let (x, y, w, h) = scale_to_source(&bbox, 0.5, 1000, 1000);
        assert!((x - 40.0).abs() < 1e-6);
        assert!((y - 20.0).abs() < 1e-6);
        assert!((w - 80.0).abs() < 1e-6);
        assert!((h - 32.0).abs() < 1e-6);
    }

    #[test]
    fn scale_to_source_clamps_to_bounds() {
        // Bbox nominally lands outside source bounds — clamp.
        let bbox = HeatmapBox { x: 250, y: 250, width: 100, height: 100, score: 0.9 };
        let (x, y, w, h) = scale_to_source(&bbox, 1.0, 300, 300);
        // Nominal source coords: (500, 500, 200, 200) — but source is 300x300.
        assert_eq!(x, 300.0);
        assert_eq!(y, 300.0);
        assert_eq!(w, 0.0);
        assert_eq!(h, 0.0);
    }
}
