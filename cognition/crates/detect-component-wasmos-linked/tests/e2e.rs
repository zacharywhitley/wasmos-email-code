// End-to-end integration test for the Path A wasmos-linked Detect
// embedder.
//
// Loads target/wasm32-wasip1/release/detect.composed.wasm — the FULL
// composed artifact (detect_component + inference-provider-ort
// plugged via `wac plug`, see scripts/compose.sh). The composed
// component imports `host:onnx-runtime` + `wasi:*`; this embedder
// wires wasmos-runtime as the driver and hand-implements
// `host:onnx-runtime` natively via `ort`.
//
// The correctness gate per docs/wasmos-integration-plan.md §4 —
// carried forward from the retired detect-wasmos-host sibling — is
// IoU tolerance vs. bus.jpg (the canonical Ultralytics fixture —
// four `person` + one `bus`, IoU ≥ 0.85 against the Python-ORT
// reference boxes computed by scratchpad/compute_reference.py).
// Wasmos-runtime is a transparent wrapper (M9 followup), so any drift
// beyond the source crate's tolerance envelope would flag a
// substantive regression.
//
// Also exercises `wasmos_runtime::boot::parse_manifest_from_wasm`
// against the composed artifact as the manifest-parse smoke test
// (§4, item 3). The composed component carries a
// `wasmos-provider-manifest` custom section per docs/wasmos-
// integration-plan.md §2.
//
// Requires:
//   1. YOLOv8n bundle at $YOLOV8N_MODEL_DIR (default
//      /Users/zacharywhitley/git/cognition-models/yolov8n),
//      containing model.onnx + labels.json + bus.jpg.
//   2. detect.composed.wasm at target/wasm32-wasip1/release/.
// Skips gracefully if either is missing (CI has neither).

use std::path::PathBuf;

use detect_component_wasmos_linked::{
    parse_provider_manifest, run_detect, DetectionOut, DetectRequest,
};

fn model_dir() -> PathBuf {
    if let Ok(p) = std::env::var("YOLOV8N_MODEL_DIR") {
        PathBuf::from(p)
    } else {
        PathBuf::from("/Users/zacharywhitley/git/cognition-models/yolov8n")
    }
}

fn component_wasm_path() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest.parent().unwrap().parent().unwrap();
    workspace_root.join("target/wasm32-wasip1/release/detect.composed.wasm")
}

/// Reference detections from scratchpad/compute_reference.py against
/// bus.jpg (810x1080). Absolute pixel coordinates. Boxes are xyxy;
/// the tolerance is IoU >= 0.85 (roomy — the actual Rust-side match
/// against this Python reference produces IoU >= 0.95 for all five,
/// but the looser value survives an ORT-version drift). Inherited
/// from the retired detect-wasmos-host sibling's `REFERENCE`.
struct Ref {
    label: &'static str,
    xyxy: [f32; 4],
    /// Minimum confidence we require.
    conf_min: f32,
    /// Minimum IoU between the fixture box and the matched Rust
    /// output.
    iou_min: f32,
}

const REFERENCE: &[Ref] = &[
    Ref { label: "person", xyxy: [671.0, 384.6, 810.0, 880.0], conf_min: 0.80, iou_min: 0.85 },
    Ref { label: "person", xyxy: [221.5, 407.2, 343.7, 856.2], conf_min: 0.80, iou_min: 0.85 },
    Ref { label: "person", xyxy: [50.2, 397.7, 244.5, 905.4], conf_min: 0.80, iou_min: 0.85 },
    Ref { label: "bus", xyxy: [30.9, 231.2, 800.7, 777.7], conf_min: 0.75, iou_min: 0.85 },
    Ref { label: "person", xyxy: [0.5, 549.1, 59.2, 868.3], conf_min: 0.35, iou_min: 0.80 },
];

fn iou(a: [f32; 4], b: [f32; 4]) -> f32 {
    let ix1 = a[0].max(b[0]);
    let iy1 = a[1].max(b[1]);
    let ix2 = a[2].min(b[2]);
    let iy2 = a[3].min(b[3]);
    let iw = (ix2 - ix1).max(0.0);
    let ih = (iy2 - iy1).max(0.0);
    let inter = iw * ih;
    let area_a = (a[2] - a[0]) * (a[3] - a[1]);
    let area_b = (b[2] - b[0]) * (b[3] - b[1]);
    let union = area_a + area_b - inter;
    if union <= 0.0 { 0.0 } else { inter / union }
}

fn to_xyxy(d: &DetectionOut) -> [f32; 4] {
    [
        d.pixel_x,
        d.pixel_y,
        d.pixel_x + d.pixel_width,
        d.pixel_y + d.pixel_height,
    ]
}

fn skip_if_missing(paths: &[PathBuf]) -> bool {
    for p in paths {
        if !p.exists() {
            println!(
                "SKIP: {} not present; skipping end-to-end detect test",
                p.display()
            );
            return true;
        }
    }
    false
}

#[test]
fn parse_manifest_finds_provider_manifest_custom_section() {
    let component = component_wasm_path();
    if skip_if_missing(&[component.clone()]) {
        return;
    }
    let bytes = std::fs::read(&component).expect("read composed wasm");
    let manifest = parse_provider_manifest(&bytes)
        .expect("wasmos resolver should parse composed component's manifest");
    println!(
        "resolver parsed manifest: name='{}' provides={:?} requires={:?} priority={}",
        manifest.name, manifest.provides, manifest.requires, manifest.priority
    );
    // The composed artifact carries the manifest from the plugged
    // inference-provider-ort's `provider-manifest.json` (see
    // docs/wasmos-integration-plan.md §2). Assert the name is non-
    // empty so a future manifest-carrier regression trips the test
    // rather than silently no-oping.
    assert!(!manifest.name.is_empty(), "manifest name should be non-empty");
}

#[test]
fn detect_matches_ultralytics_bus_jpg_reference_via_wasmos_composition() {
    let model_dir = model_dir();
    let bus = model_dir.join("bus.jpg");
    let component = component_wasm_path();
    let required = [
        model_dir.join("model.onnx"),
        model_dir.join("labels.json"),
        bus.clone(),
        component.clone(),
    ];
    if skip_if_missing(&required) {
        return;
    }

    let request = DetectRequest {
        component_wasm: component,
        model_dir,
        image_path: bus,
        confidence: None,        // component default 0.25
        iou: None,               // component default 0.7
        max_detections: None,    // component default 300
    };

    let result = run_detect(&request).expect("run_detect");
    println!(
        "wasmos-linked detect result: {}x{}, {} detections, inference {:.2}s",
        result.image_width,
        result.image_height,
        result.detections.len(),
        result.inference_seconds
    );
    for d in &result.detections {
        let xyxy = to_xyxy(d);
        println!(
            "  {:14} conf={:.4}  xyxy=[{:.1},{:.1},{:.1},{:.1}]",
            d.label, d.confidence, xyxy[0], xyxy[1], xyxy[2], xyxy[3]
        );
    }

    // Structural expectations.
    assert_eq!(result.image_width, 810);
    assert_eq!(result.image_height, 1080);
    assert!(
        result.detections.len() >= 5,
        "expected at least 5 detections; got {}",
        result.detections.len()
    );

    // Every reference detection must find a same-label Rust detection
    // within IoU tolerance and above the confidence minimum.
    // Additional low-confidence detections are unconstrained.
    for r in REFERENCE {
        let matched = result
            .detections
            .iter()
            .filter(|d| d.label == r.label)
            .map(|d| {
                let box_iou = iou(r.xyxy, to_xyxy(d));
                (d, box_iou)
            })
            .max_by(|a, b| {
                a.1.partial_cmp(&b.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        let Some((matched, iou_val)) = matched else {
            panic!(
                "no {} detection at all; got {:?}",
                r.label,
                result
                    .detections
                    .iter()
                    .map(|d| (&d.label, d.confidence))
                    .collect::<Vec<_>>()
            );
        };
        assert!(
            iou_val >= r.iou_min,
            "reference {:?} at {:?}: best {} match had IoU {:.4} (min {:.2}); \
             matched xyxy={:?} conf={:.4}",
            r.label,
            r.xyxy,
            r.label,
            iou_val,
            r.iou_min,
            to_xyxy(matched),
            matched.confidence
        );
        assert!(
            matched.confidence >= r.conf_min,
            "reference {:?} at {:?}: matched IoU={:.4} but confidence {:.4} < {:.2}",
            r.label,
            r.xyxy,
            iou_val,
            matched.confidence,
            r.conf_min
        );
    }

    // Plan §7.2 "four person + one bus" head-count sanity check.
    let n_person = result.detections.iter().filter(|d| d.label == "person").count();
    let n_bus = result.detections.iter().filter(|d| d.label == "bus").count();
    assert!(
        n_person >= 4,
        "expected >= 4 person detections, got {n_person}"
    );
    assert!(n_bus >= 1, "expected >= 1 bus detection, got {n_bus}");
}
