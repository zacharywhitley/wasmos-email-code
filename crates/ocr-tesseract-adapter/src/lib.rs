// ocr-tesseract-adapter — Tesseract-backed implementation of the
// unified `tegmentum:ai/vision.detect` verb.  Under the "OCR is
// object detection where the label is the recognized text"
// architectural model, tesseract's region tree fans out into
// one `Detection` per WORD.
//
// Adapter role:
//
//   1. Resolves the default language (`eng`) and calls
//      `tegmentum:ocr-model-provider.load(name)` for the
//      traineddata bytes.
//   2. Calls `tesseract:ocr/run.run(...)` with `want_regions: true`
//      so the shim emits its DFS-preorder flat region forest
//      (blocks/paras/lines/words/symbols).
//   3. Filters that forest to `level == word` and emits one
//      `Detection { label: text, confidence: word_conf/100.0,
//      box: pixel-space rect }` per surviving node.
//   4. Falls back to one whole-image Detection when the plugged
//      tesseract build didn't emit regions (or the page was
//      empty).
//
// The pre-2026-09-24 rich API (`tegmentum:ai/ocr.recognize` +
// `.recognize-text` + `tegmentum:ai/read`) was retired alongside
// the migration to a single unified surface.  Callers who need
// prose-shaped output join Detection labels in reading order at
// the caller side; the adapter no longer emits Documents.

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "ocr-tesseract",
        path: "wit",
        generate_all,
    });
}

// -- WasmOS provider-manifest custom section ---------------------------
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::vision::{
    BoundingBox, Detection, DetectionOptions, Guest as VisionGuest, Image, ImageFormat,
    VisionError,
};
// Same-shape sibling interface for pipeline composition — see
// wit/text-recognize.wit.  This adapter's `recognize` is a thin
// delegate to `VisionGuest::detect`.
use bindings::exports::tegmentum::ai::text_recognize::Guest as TextRecognizeGuest;
use bindings::tegmentum::ocr_model_provider::ocr_model_provider::{
    self as provider, ModelError,
};
use bindings::tesseract::ocr::run::{
    self as tess_run, Error as RunError, Level as TessLevel, Oem as TessOem, Psm as TessPsm,
    RegionNode as TessRegionNode, RunOptions, RunResult,
};

struct Component;

/// Reference-adapter default: English traineddata + full Tesseract
/// LSTM engine + auto page-segmentation.  Callers who need
/// per-language routing or per-PSM control can wire another
/// adapter (or extend the `DetectionOptions` schema to carry
/// them; today the field is opaque per the vision.wit contract).
const DEFAULT_LANGUAGE: &str = "eng";
const DEFAULT_PSM: TessPsm = TessPsm::Auto;
const DEFAULT_OEM: TessOem = TessOem::Default;

/// Delegate to `VisionGuest::detect` — same semantics.  See
/// wit/text-recognize.wit for why this second-name export
/// exists (composition-time role disambiguation for
/// ocr-pipeline-component).
impl TextRecognizeGuest for Component {
    fn recognize(
        img: Image,
        options: Option<DetectionOptions>,
    ) -> Result<Vec<Detection>, VisionError> {
        <Component as VisionGuest>::detect(img, options)
    }
}

impl VisionGuest for Component {
    fn detect(
        img: Image,
        _options: Option<DetectionOptions>,
    ) -> Result<Vec<Detection>, VisionError> {
        reject_empty_bytes(&img)?;

        let traineddata = provider::load(DEFAULT_LANGUAGE).map_err(model_error_to_vision)?;
        let opts = RunOptions {
            want_regions: true,
            want_hocr: false,
            want_tsv: false,
        };
        let result = tess_run::run(
            &traineddata,
            &img.data,
            DEFAULT_LANGUAGE,
            DEFAULT_OEM,
            DEFAULT_PSM,
            opts,
        )
        .map_err(run_error_to_vision)?;

        match result.regions.as_deref() {
            Some(nodes) if !nodes.is_empty() => Ok(words_to_detections(nodes)),
            _ => Ok(vec![whole_image_detection(&result, &img)?]),
        }
    }
}

/// Filter tesseract's flat region forest to word-level nodes and
/// map each to a `Detection`.  Tesseract's confidence is `0..100`
/// (or `-1` if unavailable per node); we clamp to `[0.0, 1.0]`
/// and treat `-1` as a `0.0` sentinel — the caller can spot it
/// against a threshold if they care.
fn words_to_detections(nodes: &[TessRegionNode]) -> Vec<Detection> {
    nodes
        .iter()
        .filter(|n| matches!(n.kind, TessLevel::Word))
        .map(|n| Detection {
            label: n.text.clone(),
            confidence: (n.confidence.max(0.0) / 100.0).min(1.0),
            box_: BoundingBox {
                x: n.left as f32,
                y: n.top as f32,
                width: n.right.saturating_sub(n.left) as f32,
                height: n.bottom.saturating_sub(n.top) as f32,
            },
        })
        .collect()
}

/// Fallback: emit ONE Detection covering the whole page with the
/// concatenated text + page-level mean confidence.  Fires when the
/// plugged tesseract build doesn't emit regions or the page was
/// empty (no words recognized).  Matches trocr's whole-image shape
/// so a downstream OCR-pipeline component can compose either
/// backend uniformly.
fn whole_image_detection(result: &RunResult, img: &Image) -> Result<Detection, VisionError> {
    let (w, h) = decode_dims(&img.data, img.format)?;
    let confidence = match result.mean_confidence {
        -1 => 1.0,
        v => (v as f32) / 100.0,
    };
    Ok(Detection {
        label: result.text.clone(),
        confidence,
        box_: BoundingBox {
            x: 0.0,
            y: 0.0,
            width: w as f32,
            height: h as f32,
        },
    })
}

/// Header-only dimensions extract for the fallback whole-image
/// bbox.  Cheap: one JPEG/PNG/WebP header parse.
fn decode_dims(data: &[u8], format: ImageFormat) -> Result<(u32, u32), VisionError> {
    use image::ImageFormat as ImgFmt;
    let img_fmt = match format {
        ImageFormat::Jpeg => ImgFmt::Jpeg,
        ImageFormat::Png => ImgFmt::Png,
        ImageFormat::Webp => ImgFmt::WebP,
    };
    let cursor = std::io::Cursor::new(data);
    let mut reader = image::ImageReader::new(cursor);
    reader.set_format(img_fmt);
    reader
        .into_dimensions()
        .map_err(|e| VisionError::InvalidInput(format!("dims parse: {e}")))
}

fn reject_empty_bytes(img: &Image) -> Result<(), VisionError> {
    if img.data.is_empty() {
        return Err(VisionError::InvalidInput("image bytes empty".to_string()));
    }
    Ok(())
}

fn model_error_to_vision(e: ModelError) -> VisionError {
    match e {
        ModelError::NotFound(m) => VisionError::InferenceFailed(format!("model not found: {m}")),
        ModelError::ReadFailed(m) => {
            VisionError::InferenceFailed(format!("model read: {m}"))
        }
        ModelError::Internal(m) => VisionError::InferenceFailed(format!("model internal: {m}")),
    }
}

fn run_error_to_vision(e: RunError) -> VisionError {
    match e {
        RunError::InvalidTraineddata(m) => {
            VisionError::InferenceFailed(format!("invalid-traineddata: {m}"))
        }
        RunError::InitFailed(m) => VisionError::InferenceFailed(format!("init-failed: {m}")),
        RunError::NoImage => VisionError::InvalidInput("no image".to_string()),
        RunError::DecodeFailed(m) => VisionError::InvalidInput(format!("decode-failed: {m}")),
        RunError::RecognizeFailed(m) => {
            VisionError::InferenceFailed(format!("recognize-failed: {m}"))
        }
        RunError::InvalidArgument(m) => VisionError::InvalidInput(format!("invalid-arg: {m}")),
        RunError::Internal(m) => VisionError::InferenceFailed(format!("internal: {m}")),
    }
}

#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;
    use bindings::tesseract::ocr::run::RegionNode as N;

    fn word_node(text: &str, conf: f32, l: u32, t: u32, r: u32, b: u32) -> N {
        N {
            kind: TessLevel::Word,
            parent: Some(0),
            text: text.to_string(),
            confidence: conf,
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    fn line_node(l: u32, t: u32, r: u32, b: u32) -> N {
        N {
            kind: TessLevel::Textline,
            parent: Some(0),
            text: String::new(),
            confidence: -1.0,
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn words_to_detections_filters_to_word_level() {
        let nodes = vec![
            line_node(0, 0, 100, 20),
            word_node("Hello", 92.5, 10, 5, 60, 20),
            word_node("world", 88.0, 65, 5, 95, 20),
        ];
        let dets = words_to_detections(&nodes);
        assert_eq!(dets.len(), 2);
        assert_eq!(dets[0].label, "Hello");
        assert!((dets[0].confidence - 0.925).abs() < 1e-4);
        assert_eq!(dets[0].box_.x as u32, 10);
        assert_eq!(dets[0].box_.width as u32, 50);
        assert_eq!(dets[1].label, "world");
        assert!((dets[1].confidence - 0.88).abs() < 1e-4);
    }

    #[test]
    fn words_to_detections_clamps_confidence_and_handles_missing() {
        // Tesseract emits -1.0 when confidence is unavailable per
        // node; we clamp that to 0.0 rather than propagate a
        // negative confidence to the vision surface.
        let nodes = vec![word_node("x", -1.0, 0, 0, 10, 10)];
        let dets = words_to_detections(&nodes);
        assert_eq!(dets.len(), 1);
        assert_eq!(dets[0].confidence, 0.0);
    }

    #[test]
    fn words_to_detections_empty_forest_returns_empty_vec() {
        assert!(words_to_detections(&[]).is_empty());
    }

    #[test]
    fn words_to_detections_ignores_non_word_kinds() {
        let nodes = vec![
            N { kind: TessLevel::Block, parent: None, text: "".into(), confidence: 0.0, left: 0, top: 0, right: 100, bottom: 100 },
            N { kind: TessLevel::Para, parent: Some(0), text: "".into(), confidence: 0.0, left: 0, top: 0, right: 100, bottom: 50 },
            N { kind: TessLevel::Symbol, parent: Some(0), text: "H".into(), confidence: 95.0, left: 10, top: 5, right: 20, bottom: 20 },
            word_node("Hello", 92.5, 10, 5, 60, 20),
        ];
        let dets = words_to_detections(&nodes);
        assert_eq!(dets.len(), 1);
        assert_eq!(dets[0].label, "Hello");
    }
}
