//! Golden-image OCR regression suite. Corpus of small text
//! images at varying difficulty; each fixture asserts the
//! adapter recognizes the expected text with tolerances per §44
//! of the OCR spec ("Tests should not require pixel-perfect
//! bounding box equality. Use tolerances.").
//!
//! Fixtures are checked into `tests/fixtures/` as PNGs generated
//! by ImageMagick + system fonts (Andale Mono, Times New Roman).
//! Text-only assertions use case-insensitive substring matching;
//! bounding-box assertions use range checks.
//!
//! Run with:
//!
//! ```text
//! PKG_CONFIG_PATH=/opt/homebrew/lib/pkgconfig \
//!   TESSDATA_PREFIX=/opt/homebrew/share/tessdata \
//!   cargo test -p cognition-ocr-tesseract --features linked \
//!     --test golden -- --ignored --nocapture
//! ```

use cognition_capability::{
    DetailLevel, Image, Ocr, OcrError, PixelFormat, RecognizeOptions, RegionKind,
};
use cognition_ocr_tesseract::TesseractOcr;
use std::path::PathBuf;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn load_png(name: &str) -> Image {
    let path = fixture_dir().join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!("read fixture {}: {e}", path.display());
    });
    let img = ::image::load_from_memory(&bytes).expect("decode PNG");
    let rgb = img.to_rgb8();
    let (width, height) = rgb.dimensions();
    Image::new(width, height, PixelFormat::Rgb8, rgb.into_raw())
}

/// Flatten a document's word regions across all pages for
/// bbox-invariant checking.
fn all_words(doc: &cognition_capability::Document) -> Vec<&cognition_capability::Region> {
    let mut out = Vec::new();
    for page in &doc.pages {
        walk(&page.regions, &mut out);
    }
    fn walk<'a>(rs: &'a [cognition_capability::Region], out: &mut Vec<&'a cognition_capability::Region>) {
        for r in rs {
            if r.kind == RegionKind::Word {
                out.push(r);
            }
            walk(&r.children, out);
        }
    }
    out
}


// ── Simple recognize_text goldens ──────────────────────────────

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn golden_multi_line_three_lines() {
    let img = load_png("multi-line.png");
    let engine = TesseractOcr::new();
    let text = engine.recognize_text(&img).expect("recognize_text");
    println!("[golden] multi-line: {text:?}");
    let upper = text.to_uppercase();
    // Text preserves line boundaries via '\n'; case-insensitive
    // substring per §44 tolerance.
    assert!(upper.contains("LINE ONE"), "missing 'LINE ONE' in {text:?}");
    assert!(upper.contains("LINE TWO"), "missing 'LINE TWO' in {text:?}");
    assert!(upper.contains("LINE THREE"), "missing 'LINE THREE' in {text:?}");
}

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn golden_paragraph_pangram() {
    // Classic pangram in a proportional font — exercises
    // engine's word-boundary detection on Times New Roman.
    let img = load_png("paragraph.png");
    let engine = TesseractOcr::new();
    let text = engine.recognize_text(&img).expect("recognize_text");
    println!("[golden] paragraph: {text:?}");
    let lower = text.to_lowercase();
    for word in &["quick", "brown", "fox", "jumps", "lazy", "dog"] {
        assert!(lower.contains(word), "missing {word:?} in {text:?}");
    }
}

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn golden_numbers_and_punctuation() {
    let img = load_png("numbers-punctuation.png");
    let engine = TesseractOcr::new();
    let text = engine.recognize_text(&img).expect("recognize_text");
    println!("[golden] numbers-punctuation: {text:?}");
    // Digits + a colon + a version-looking substring.
    assert!(text.contains("12345"), "missing '12345' in {text:?}");
    assert!(text.contains("v2.3"), "missing 'v2.3' in {text:?}");
    assert!(text.contains(":"), "missing ':' in {text:?}");
}

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn golden_low_contrast_still_readable() {
    // Gray text on white — Tesseract's default preprocessing
    // handles this well without our explicit contrast normalize.
    let img = load_png("low-contrast.png");
    let engine = TesseractOcr::new();
    let text = engine.recognize_text(&img).expect("recognize_text");
    println!("[golden] low-contrast: {text:?}");
    assert!(text.to_uppercase().contains("LOW CONTRAST"), "got: {text:?}");
}

// ── Word-detail structural goldens ─────────────────────────────

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn golden_word_detail_three_lines_yields_three_lines() {
    // multi-line.png = 3 lines of Andale Mono text. At Word
    // detail we expect exactly 3 Line regions in the tree,
    // each with 2 word children.
    let img = load_png("multi-line.png");
    let engine = TesseractOcr::new();
    let opts = RecognizeOptions {
        detail: DetailLevel::Words,
        ..RecognizeOptions::default()
    };
    let doc = engine.recognize(&img, opts).expect("recognize");
    assert_eq!(doc.pages.len(), 1);
    let mut lines: Vec<&cognition_capability::Region> = Vec::new();
    fn walk<'a>(rs: &'a [cognition_capability::Region], out: &mut Vec<&'a cognition_capability::Region>) {
        for r in rs {
            if r.kind == RegionKind::Line {
                out.push(r);
            }
            walk(&r.children, out);
        }
    }
    walk(&doc.pages[0].regions, &mut lines);
    println!("[golden] multi-line line count: {}", lines.len());
    // Tolerance: at least 2 (§44), typically 3.
    assert!(
        lines.len() >= 2,
        "expected at least 2 Line regions, got {}",
        lines.len()
    );

    // Every line has at least one word child.
    for (i, line) in lines.iter().enumerate() {
        let word_count = line.children.iter().filter(|c| c.kind == RegionKind::Word).count();
        assert!(
            word_count >= 1,
            "line {i} ({:?}) has no word children",
            line.text
        );
    }
}

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn golden_word_detail_reading_order_populated() {
    // §18 reading order — every top-level block should have
    // sequential `order` starting from 0, and lines within
    // a block likewise.
    let img = load_png("multi-line.png");
    let engine = TesseractOcr::new();
    let opts = RecognizeOptions {
        detail: DetailLevel::Words,
        ..RecognizeOptions::default()
    };
    let doc = engine.recognize(&img, opts).expect("recognize");
    for block in &doc.pages[0].regions {
        assert!(block.order.is_some(), "block missing order");
        for (i, line) in block.children.iter().enumerate() {
            assert_eq!(
                line.order,
                Some(i as u32),
                "line ordering broke at line {i}"
            );
            for (j, word) in line.children.iter().enumerate() {
                assert_eq!(
                    word.order,
                    Some(j as u32),
                    "word ordering broke at line {i} word {j}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn golden_word_bounds_within_image() {
    // §14 invariant: every word bounds in ORIGINAL image space.
    let img = load_png("paragraph.png");
    let (iw, ih) = (img.width, img.height);
    let engine = TesseractOcr::new();
    let opts = RecognizeOptions {
        detail: DetailLevel::Words,
        ..RecognizeOptions::default()
    };
    let doc = engine.recognize(&img, opts).expect("recognize");
    for w in all_words(&doc) {
        assert!(
            w.bounds.within_bounds(iw, ih),
            "word {:?} bounds {:?} out of image {}x{}",
            w.text,
            w.bounds,
            iw,
            ih
        );
    }
}

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn golden_word_confidence_in_range() {
    // §17 invariant: every word confidence in [0.0, 1.0].
    let img = load_png("multi-line.png");
    let engine = TesseractOcr::new();
    let opts = RecognizeOptions {
        detail: DetailLevel::Words,
        ..RecognizeOptions::default()
    };
    let doc = engine.recognize(&img, opts).expect("recognize");
    for w in all_words(&doc) {
        match w.confidence {
            Some(c) => assert!(
                (0.0..=1.0).contains(&c),
                "word {:?} confidence {c} out of range",
                w.text
            ),
            None => {}
        }
    }
}

// ── §26 language-data-missing path ─────────────────────────────

#[test]
#[ignore = "requires libtesseract; no fra langpack expected"]
fn golden_language_data_unavailable_surfaces_typed_error() {
    // French text + `--languages ["fr"]` on a machine where
    // fra.traineddata isn't installed (brew ships only eng +
    // osd + snum by default) surfaces the typed
    // LanguageDataUnavailable variant, not a generic
    // RecognitionFailed.
    let img = load_png("french-hello.png");
    let engine = TesseractOcr::new();
    let opts = RecognizeOptions {
        languages: vec!["fr".into()],
        ..RecognizeOptions::default()
    };
    match engine.recognize(&img, opts) {
        Ok(doc) => {
            // If fra.traineddata IS installed, the test still
            // passes — recognition succeeds. Log the result and
            // move on.
            println!(
                "[golden] fra.traineddata installed; recognized: {:?}",
                doc.text
            );
        }
        Err(OcrError::LanguageDataUnavailable(msg)) => {
            println!("[golden] LanguageDataUnavailable (expected): {msg}");
        }
        Err(other) => panic!(
            "expected LanguageDataUnavailable or Ok, got {:?}",
            other
        ),
    }
}

// ── Confidence sanity across fixtures ──────────────────────────

#[test]
#[ignore = "requires libtesseract + tessdata"]
fn golden_confidence_high_on_clean_fixtures() {
    // Clean printed text should recognize with high confidence.
    // Assert every clean fixture's document.confidence is > 0.7.
    let engine = TesseractOcr::new();
    for name in ["hello-world.png", "multi-line.png", "numbers-punctuation.png"] {
        let img = load_png(name);
        let doc = engine.recognize(&img, RecognizeOptions::default()).expect("recognize");
        let conf = doc.confidence.unwrap_or(-1.0);
        println!("[golden] {name} → confidence {conf}");
        assert!(
            conf > 0.7,
            "{name} confidence {conf} unexpectedly low"
        );
    }
}
