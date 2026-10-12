//! End-to-end smoke test for [`cognition_ocr_tesseract::TesseractOcr`].
//!
//! Runs against a real libtesseract via the linked build.
//! `#[ignore]` in normal `cargo test`; run explicitly with:
//!
//! ```text
//! PKG_CONFIG_PATH=/opt/homebrew/lib/pkgconfig \
//!   cargo test -p cognition-ocr-tesseract --features linked \
//!     -- --ignored --nocapture
//! ```
//!
//! The test synthesizes a small image programmatically (no
//! external fixture required) — a white background with a
//! horizontal band of black pixels near the top. Tesseract
//! won't decode this as any specific text (there aren't real
//! glyphs), but the round-trip proves:
//!
//! - Adapter loads a real Tesseract engine (language pack
//!   discovery works)
//! - Image bytes flow through set_frame
//! - get_text returns something (even an empty string)
//! - Confidence normalization runs cleanly
//! - Metadata is populated per §24

use cognition_capability::{Image, Ocr, PixelFormat, RecognizeOptions};
use cognition_ocr_tesseract::TesseractOcr;

fn synthesized_white_image(width: u32, height: u32) -> Image {
    // Solid white background — Tesseract handles empty images
    // gracefully. Synthesized to keep the test hermetic.
    let mut pixels = vec![255u8; (width * height * 3) as usize];
    // Add a horizontal black band at row 5 to give Tesseract
    // something to find. Not real glyphs — we're testing the
    // plumbing, not accuracy.
    let stride = (width * 3) as usize;
    for y in 5..7u32 {
        let start = (y as usize) * stride + 10 * 3;
        for i in start..(start + 30 * 3) {
            pixels[i] = 0;
        }
    }
    Image::new(width, height, PixelFormat::Rgb8, pixels)
}

#[test]
#[ignore = "requires libtesseract + eng.traineddata at runtime; run with --features linked --ignored"]
fn end_to_end_recognize_text() {
    let engine = TesseractOcr::new().with_languages(["en"]);
    let img = synthesized_white_image(80, 30);
    let text = engine
        .recognize_text(&img)
        .expect("recognize_text (empty text OK — testing plumbing)");
    println!("[smoke] recognize_text returned {} chars: {text:?}", text.len());
    // Text may be empty (no real glyphs) or noise — both fine.
    // We're validating the plumbing works.
}

#[test]
#[ignore = "requires libtesseract + eng.traineddata at runtime"]
fn end_to_end_recognize_populates_document_metadata() {
    let engine = TesseractOcr::new();
    let img = synthesized_white_image(80, 30);
    let doc = engine
        .recognize(&img, RecognizeOptions::default())
        .expect("recognize");

    // Metadata per §24.
    let meta = &doc.metadata;
    assert_eq!(meta.implementation.as_deref(), Some("cognition-ocr-tesseract"));
    assert!(meta.implementation_version.is_some());

    // Single page carrying the same image dimensions.
    assert_eq!(doc.pages.len(), 1);
    assert_eq!(doc.pages[0].index, 0);
    assert_eq!(doc.pages[0].width, 80);
    assert_eq!(doc.pages[0].height, 30);

    // §14 invariant: any regions returned are within source
    // image bounds.
    for page in &doc.pages {
        for region in &page.regions {
            assert!(region.bounds.within_bounds(page.width, page.height));
        }
    }

    // §17 invariant: confidence, if present, in [0.0, 1.0].
    if let Some(c) = doc.confidence {
        assert!((0.0..=1.0).contains(&c), "confidence out of range: {c}");
    }

    // §19 redundancy: page-level region.text should equal
    // document.text (single block).
    let page_text = doc.pages[0]
        .regions
        .iter()
        .map(|r| r.text.as_str())
        .collect::<Vec<_>>()
        .join("");
    assert_eq!(page_text, doc.text);

    println!(
        "[smoke] recognize returned document with text {:?}, confidence {:?}",
        doc.text, doc.confidence
    );
}

#[test]
#[ignore = "requires libtesseract"]
fn end_to_end_unknown_language_surfaces_typed_error() {
    let engine = TesseractOcr::new();
    let img = synthesized_white_image(80, 30);
    let opts = RecognizeOptions {
        languages: vec!["klingon".into()],
        ..RecognizeOptions::default()
    };
    match engine.recognize(&img, opts) {
        Ok(_) => panic!("expected UnsupportedLanguage on klingon"),
        Err(cognition_capability::OcrError::UnsupportedLanguage(msg)) => {
            assert!(msg.contains("klingon"), "unexpected msg: {msg}");
        }
        Err(other) => panic!("expected UnsupportedLanguage, got {:?}", other),
    }
}

#[test]
#[ignore = "requires libtesseract"]
fn end_to_end_region_option_out_of_bounds_rejected() {
    // §16 region option — v0.2 lands the crop. In-bounds rects now
    // succeed (and apply the crop via Tesseract's set_rectangle);
    // only OUT-OF-BOUNDS rects surface InvalidRegion. (The pre-v0.2
    // test asserted that v0.1 rejected every region unconditionally
    // — that semantic retired when the crop logic landed, so this
    // test now exercises the out-of-bounds branch instead.)
    let engine = TesseractOcr::new();
    let img = synthesized_white_image(80, 30);
    let opts = RecognizeOptions {
        // The image is 80×30; this rect extends to y=35 — out of
        // bounds, so `within_bounds` returns false and InvalidRegion
        // fires before Tesseract is touched.
        region: Some(cognition_capability::OcrRect::new(0.0, 20.0, 40.0, 15.0)),
        ..RecognizeOptions::default()
    };
    match engine.recognize(&img, opts) {
        Ok(_) => panic!("expected InvalidRegion on out-of-bounds crop request"),
        Err(cognition_capability::OcrError::InvalidRegion) => { /* ok */ }
        Err(other) => panic!("expected InvalidRegion, got {:?}", other),
    }
}
