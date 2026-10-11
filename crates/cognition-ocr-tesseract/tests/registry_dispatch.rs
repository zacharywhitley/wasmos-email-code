//! Registry-dispatch integration test — drives Tesseract
//! through the SDK-level `read` verb + OcrRegistry.
//!
//! Proves the §42 SDK layer end-to-end: application code writes
//! `cognition_capability::ocr::read(&image, &registry, None)`
//! without knowing which backend is registered. Two mock
//! backends + one real TesseractOcr all satisfy the same
//! dispatch path.
//!
//! `#[ignore]` — run with `--features linked`.

use cognition_capability::{
    ocr::{read, Ocr, OcrRegistry},
    Document, Image, OcrError, PixelFormat, RecognizeOptions,
};
use cognition_id::{Digest, ResourceId, ResourceKind, Revision};
use cognition_ocr_tesseract::TesseractOcr;
use std::path::PathBuf;
use std::sync::Arc;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-world.png")
}

fn load_png(path: &std::path::Path) -> Image {
    let bytes = std::fs::read(path).expect("read fixture");
    let img = ::image::load_from_memory(&bytes).expect("decode PNG");
    let rgb = img.to_rgb8();
    let (width, height) = rgb.dimensions();
    Image::new(width, height, PixelFormat::Rgb8, rgb.into_raw())
}

fn digest_impl_id(name: &str) -> ResourceId {
    ResourceId::new(
        ResourceKind::Implementation,
        "tegmentum",
        name,
        Some(Revision::Digest(Digest::sha256_of(name.as_bytes()))),
    )
    .unwrap()
}

/// Mock "neural OCR" backend — echoes a fixed string so we can
/// tell it apart from the real Tesseract in dispatch tests.
struct MockNeural;
impl Ocr for MockNeural {
    fn recognize_text(&self, _image: &Image) -> Result<String, OcrError> {
        Ok("MOCK NEURAL OUTPUT".into())
    }
    fn recognize(
        &self,
        image: &Image,
        _options: RecognizeOptions,
    ) -> Result<Document, OcrError> {
        Ok(Document {
            text: "MOCK NEURAL OUTPUT".into(),
            pages: vec![cognition_capability::Page {
                index: 0,
                width: image.width,
                height: image.height,
                regions: vec![],
            }],
            language: Some("en".into()),
            confidence: Some(0.5),
            metadata: cognition_capability::DocumentMetadata {
                implementation: Some("mock-neural".into()),
                implementation_version: Some("0.1".into()),
            },
        })
    }
}

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn read_dispatches_to_default_backend_when_only_tesseract_registered() {
    // Only Tesseract registered — default_backend picks it,
    // `read` returns real OCR text.
    let mut reg = OcrRegistry::new();
    reg.register(
        0,
        digest_impl_id("tesseract"),
        Arc::new(TesseractOcr::new()),
    );

    let img = load_png(&fixture_path());
    let text = read(&img, &reg, None).expect("read default");
    println!("[registry] Tesseract default → {text:?}");
    assert!(text.to_uppercase().contains("HELLO WORLD"), "got: {text}");
}

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn read_picks_tesseract_over_mock_when_tesseract_has_lower_priority() {
    // Both backends registered — priority ordering wins.
    let mut reg = OcrRegistry::new();
    reg.register(
        0,
        digest_impl_id("tesseract-real"),
        Arc::new(TesseractOcr::new()),
    );
    reg.register(10, digest_impl_id("mock-neural"), Arc::new(MockNeural));

    let img = load_png(&fixture_path());
    let text = read(&img, &reg, None).expect("read default");
    // Tesseract at priority 0 wins — we should NOT see the
    // mock's "MOCK NEURAL OUTPUT" sentinel.
    assert!(!text.contains("MOCK NEURAL"), "wrong backend picked: {text}");
    assert!(text.to_uppercase().contains("HELLO WORLD"), "got: {text}");
}

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn read_honors_preferred_tri_override() {
    // Tesseract at priority 0 (default), mock at priority 10.
    // Caller pins mock via preferred TRI — dispatch goes to
    // the mock even though Tesseract is the default.
    let tess_tri = digest_impl_id("tesseract-real");
    let mock_tri = digest_impl_id("mock-neural");
    let mut reg = OcrRegistry::new();
    reg.register(0, tess_tri, Arc::new(TesseractOcr::new()));
    reg.register(10, mock_tri.clone(), Arc::new(MockNeural));

    let img = load_png(&fixture_path());
    // With no preferred → Tesseract wins.
    let default_text = read(&img, &reg, None).expect("default");
    assert!(default_text.to_uppercase().contains("HELLO WORLD"));

    // With preferred=mock → mock wins.
    let pinned_text = read(&img, &reg, Some(&mock_tri)).expect("pinned");
    assert_eq!(pinned_text, "MOCK NEURAL OUTPUT");
}

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn read_from_two_backends_produces_two_different_outputs() {
    // §44 discipline — two materially different backends satisfy
    // the same SDK verb. Drive the same read() call twice with
    // each pinned as preferred; verify outputs differ.
    let tess_tri = digest_impl_id("tesseract-real");
    let mock_tri = digest_impl_id("mock-neural");
    let mut reg = OcrRegistry::new();
    reg.register(0, tess_tri.clone(), Arc::new(TesseractOcr::new()));
    reg.register(10, mock_tri.clone(), Arc::new(MockNeural));

    let img = load_png(&fixture_path());
    let tess_text = read(&img, &reg, Some(&tess_tri)).expect("tesseract");
    let mock_text = read(&img, &reg, Some(&mock_tri)).expect("mock");
    // Different backend, materially different output —
    // one recognizes the actual text, one echoes a sentinel.
    assert_ne!(tess_text, mock_text);
    assert!(tess_text.to_uppercase().contains("HELLO WORLD"));
    assert!(mock_text.contains("MOCK NEURAL"));
    println!("[registry] Tesseract → {tess_text:?}");
    println!("[registry] Mock      → {mock_text:?}");
}
