//! Tesseract backend for the Cognition OCR capability
//! (`cognition_capability::Ocr`).
//!
//! # Two build modes
//!
//! Default: trait-only binding. `Ocr::recognize_text` and
//! `Ocr::recognize` both return `OcrError::BackendUnavailable`
//! with a clear "enable --features linked" message. The default
//! build compiles anywhere the workspace compiles, so callers
//! can register `TesseractOcr` unconditionally and get a typed
//! error at recognition time on hosts that lack Tesseract.
//!
//! `--features linked`: pulls the `tesseract` Rust crate
//! (bindings to libtesseract + libleptonica). Both must be
//! available at build time. On macOS: `brew install tesseract`.
//! On Debian/Ubuntu: `apt install libtesseract-dev
//! libleptonica-dev`. This is the mode the Tesseract adapter
//! actually does OCR.
//!
//! # Cognition-capability integration
//!
//! `TesseractOcr` implements `cognition_capability::Ocr`. Ships
//! its own capability provider metadata:
//!
//!   implementation:         "cognition-ocr-tesseract"
//!   implementation-version: crate version (Cargo.toml)
//!
//! Rich `recognize` output (linked build) fills the
//! `Document.metadata` field with those values per §24 of the
//! OCR spec.
//!
//! # Coverage of the OCR spec
//!
//! Linked build implements:
//!
//! - `recognize_text(image)` — Tesseract's plain-text output
//! - `recognize(image, options)` at `DetailLevel::Text` — plain
//!   text wrapped in a single Document with one Page and no
//!   region tree
//! - language mapping (§10): BCP-47 tag → Tesseract's tessdata
//!   language identifier via a small built-in table (en → eng,
//!   fr → fra, de → deu, es → spa, etc.). Unknown tags surface
//!   as `UnsupportedLanguage`.
//! - pixel-format conversion: RGB8 / RGBA8 / BGR8 / BGRA8 /
//!   GRAY8 → Tesseract's expected 32-bit RGBA input via
//!   Leptonica.
//!
//! Currently deferred (documented Phase 2+):
//!
//! - Rich region-tree extraction at Word / Symbol detail levels
//!   (requires Tesseract's ResultIterator traversal)
//! - Preprocessing options (§12) — passed through as no-ops
//! - Confidence normalization on the per-region tree — the
//!   Document-level confidence is populated with Tesseract's
//!   `mean_text_conf()` divided by 100 (per §17)

use cognition_capability::{
    Document, DocumentMetadata, Image, Ocr, OcrError, Page, RecognizeOptions,
};

const IMPLEMENTATION_NAME: &str = "cognition-ocr-tesseract";
const IMPLEMENTATION_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Concrete OCR implementation backed by Tesseract.
///
/// The default build is trait-only — every `recognize*` call
/// returns `OcrError::BackendUnavailable`. `--features linked`
/// wires against the real `tesseract` crate.
pub struct TesseractOcr {
    /// BCP-47 language tags the caller asked for at construction.
    /// Empty = backend default (typically English). Overridden
    /// per-call via `RecognizeOptions.languages`.
    default_languages: Vec<String>,
}

impl TesseractOcr {
    pub fn new() -> Self {
        Self {
            default_languages: Vec::new(),
        }
    }

    /// Set default languages (BCP-47 tags). Per-call
    /// `RecognizeOptions.languages` overrides.
    pub fn with_languages<I, S>(mut self, languages: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.default_languages = languages.into_iter().map(Into::into).collect();
        self
    }
}

impl Default for TesseractOcr {
    fn default() -> Self {
        Self::new()
    }
}

// ── Default (unlinked) build — trait-only ─────────────────────

#[cfg(not(feature = "linked"))]
impl Ocr for TesseractOcr {
    fn recognize_text(&self, _image: &Image) -> Result<String, OcrError> {
        Err(OcrError::BackendUnavailable(
            "cognition-ocr-tesseract built without --features linked \
             (libtesseract not linked). Rebuild with \
             `cargo build -p cognition-ocr-tesseract --features linked` \
             and ensure libtesseract + libleptonica are installed at build time."
                .into(),
        ))
    }

    fn recognize(
        &self,
        _image: &Image,
        _options: RecognizeOptions,
    ) -> Result<Document, OcrError> {
        Err(OcrError::BackendUnavailable(
            "cognition-ocr-tesseract built without --features linked".into(),
        ))
    }
}

// ── Linked build — real Tesseract ─────────────────────────────

#[cfg(feature = "linked")]
mod linked {
    use super::*;
    use cognition_capability::{PixelFormat, Region, RegionKind};
    use tesseract::Tesseract;

    /// Map a BCP-47 language tag to Tesseract's tessdata name
    /// (§10). Table covers the common set; unknown tags return
    /// `None` so the caller surfaces `UnsupportedLanguage`.
    ///
    /// Language identifiers use ISO 639-2/T (3-letter) codes
    /// per Tesseract's traineddata naming convention.
    pub(super) fn map_language(tag: &str) -> Option<&'static str> {
        // Strip region subtag if present ("en-US" → "en").
        let primary = tag.split(&['-', '_'][..]).next().unwrap_or(tag);
        match primary {
            "en" => Some("eng"),
            "fr" => Some("fra"),
            "de" => Some("deu"),
            "es" => Some("spa"),
            "it" => Some("ita"),
            "pt" => Some("por"),
            "nl" => Some("nld"),
            "ru" => Some("rus"),
            "zh" => Some("chi_sim"),
            "ja" => Some("jpn"),
            "ko" => Some("kor"),
            "ar" => Some("ara"),
            "hi" => Some("hin"),
            _ => None,
        }
    }

    /// Convert Cognition Image bytes to something Leptonica can
    /// swallow. The `tesseract` crate's `set_frame` accepts raw
    /// pixel data; we pass RGB8 always after converting from
    /// whatever pixel-format the source has.
    fn to_rgb8(image: &Image) -> Vec<u8> {
        let px_count = image.width as usize * image.height as usize;
        match image.pixel_format {
            PixelFormat::Rgb8 => image.pixels.clone(),
            PixelFormat::Rgba8 => image
                .pixels
                .chunks(4)
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect(),
            PixelFormat::Bgr8 => image
                .pixels
                .chunks(3)
                .flat_map(|p| [p[2], p[1], p[0]])
                .collect(),
            PixelFormat::Bgra8 => image
                .pixels
                .chunks(4)
                .flat_map(|p| [p[2], p[1], p[0]])
                .collect(),
            PixelFormat::Gray8 => {
                let mut out = Vec::with_capacity(px_count * 3);
                for g in &image.pixels {
                    out.extend_from_slice(&[*g, *g, *g]);
                }
                out
            }
        }
    }

    /// Resolve the requested languages against the language map,
    /// falling back to the adapter's default set, and produce
    /// Tesseract's `eng+fra`-style joined string.
    fn resolve_language_string(
        request: &[String],
        default: &[String],
    ) -> Result<String, OcrError> {
        let source = if request.is_empty() { default } else { request };
        if source.is_empty() {
            // Backend default — Tesseract initializes eng.
            return Ok("eng".to_string());
        }
        let mut parts: Vec<&'static str> = Vec::with_capacity(source.len());
        for tag in source {
            match map_language(tag) {
                Some(t) => parts.push(t),
                None => {
                    return Err(OcrError::UnsupportedLanguage(format!(
                        "no tessdata mapping for BCP-47 tag {tag:?}"
                    )));
                }
            }
        }
        Ok(parts.join("+"))
    }

    /// Build a Tesseract engine with the requested language mix.
    fn build_engine(lang: &str) -> Result<Tesseract, OcrError> {
        Tesseract::new(None, Some(lang)).map_err(|e| {
            // Missing tessdata surfaces via the LanguageNotFound
            // arm of tesseract::InitializeError. Map to the
            // canonical spec error.
            OcrError::LanguageDataUnavailable(format!(
                "tesseract init for {lang:?}: {e}"
            ))
        })
    }

    /// Feed an RGB8 buffer + geometry into a Tesseract engine.
    fn set_image(engine: Tesseract, image: &Image) -> Result<Tesseract, OcrError> {
        let rgb = to_rgb8(image);
        // set_frame(bytes, width, height, bytes_per_pixel, bytes_per_line)
        // where bytes_per_pixel=3 for RGB8 and
        // bytes_per_line = width * 3.
        engine
            .set_frame(
                &rgb,
                image.width as i32,
                image.height as i32,
                3,
                (image.width as i32) * 3,
            )
            .map_err(|e| OcrError::UnsupportedImageFormat(format!(
                "tesseract set_frame: {e}"
            )))
    }

    pub(super) fn do_recognize_text(
        this: &TesseractOcr,
        image: &Image,
    ) -> Result<String, OcrError> {
        image.validate().map_err(|e| OcrError::UnsupportedImageFormat(e.to_string()))?;
        let lang = resolve_language_string(&[], &this.default_languages)?;
        let engine = build_engine(&lang)?;
        let mut engine = set_image(engine, image)?;
        engine
            .get_text()
            .map(|s| s.trim_end_matches('\n').to_string())
            .map_err(|e| OcrError::RecognitionFailed(format!("tesseract get_text: {e}")))
    }

    pub(super) fn do_recognize(
        this: &TesseractOcr,
        image: &Image,
        options: RecognizeOptions,
    ) -> Result<Document, OcrError> {
        image.validate().map_err(|e| OcrError::UnsupportedImageFormat(e.to_string()))?;
        // §16 region option — validate the rect lies within
        // image bounds before touching Tesseract.
        if let Some(r) = &options.region {
            if !r.within_bounds(image.width, image.height) {
                return Err(OcrError::InvalidRegion);
            }
        }
        let lang = resolve_language_string(&options.languages, &this.default_languages)?;
        let engine = build_engine(&lang)?;
        let mut engine = set_image(engine, image)?;

        // §16 region crop — apply via set_rectangle. Tesseract
        // interprets the rect in ORIGINAL image pixel space, so
        // returned TSV coordinates will already be in source-image
        // coords (matching the §14 invariant).
        if let Some(r) = &options.region {
            engine = engine.set_rectangle(
                r.x as i32,
                r.y as i32,
                r.width as i32,
                r.height as i32,
            );
        }

        // Text always.
        let text = engine
            .get_text()
            .map(|s| s.trim_end_matches('\n').to_string())
            .map_err(|e| OcrError::RecognitionFailed(format!("tesseract get_text: {e}")))?;

        // §17: mean confidence available via mean_text_conf() on
        // 0-100; normalize.
        let mean_conf = engine.mean_text_conf();
        let confidence = if mean_conf > 0 {
            Some((mean_conf as f32 / 100.0).clamp(0.0, 1.0))
        } else {
            None
        };

        // Rich region tree (Word / Line / Block level per §9).
        // Text detail = single block covering the whole image;
        // anything else drives TSV parsing.
        let regions = build_regions(&mut engine, &text, image, options.detail)?;

        let doc = Document {
            text,
            pages: vec![Page {
                index: 0,
                width: image.width,
                height: image.height,
                regions,
            }],
            language: Some(lang),
            confidence,
            metadata: DocumentMetadata {
                implementation: Some(IMPLEMENTATION_NAME.into()),
                implementation_version: Some(IMPLEMENTATION_VERSION.into()),
            },
        };
        Ok(doc)
    }

    /// Build the page's region tree at the requested detail
    /// level. Text detail = single Block covering the whole
    /// image (matches §19's "callers wanting only text should
    /// not have to walk the tree" convention). Higher detail
    /// levels drive TSV parsing.
    fn build_regions(
        engine: &mut Tesseract,
        text: &str,
        image: &Image,
        detail: cognition_capability::DetailLevel,
    ) -> Result<Vec<Region>, OcrError> {
        use cognition_capability::DetailLevel;
        match detail {
            DetailLevel::Text | DetailLevel::Blocks => {
                let bounds = cognition_capability::OcrRect::new(
                    0.0,
                    0.0,
                    image.width as f32,
                    image.height as f32,
                );
                Ok(vec![Region {
                    kind: RegionKind::Block,
                    bounds,
                    text: text.to_string(),
                    confidence: None,
                    order: Some(0),
                    children: Vec::new(),
                }])
            }
            DetailLevel::Lines | DetailLevel::Words | DetailLevel::Symbols => {
                // Tesseract's TSV output: one row per structural
                // level (page/block/paragraph/line/word). Parse
                // + assemble a Block→Line→Word tree.
                let tsv = engine.get_tsv_text(0).map_err(|e| {
                    OcrError::RecognitionFailed(format!("tesseract get_tsv_text: {e}"))
                })?;
                parse_tsv_to_regions(&tsv, detail)
            }
        }
    }

    /// Parse Tesseract's TSV output into a Block→Line→Word tree.
    ///
    /// TSV columns (Tesseract 5.x):
    ///
    ///   level page_num block_num par_num line_num word_num
    ///   left top width height conf text
    ///
    /// `level` codes: 1=page, 2=block, 3=paragraph, 4=line, 5=word.
    ///
    /// The parser walks rows in order; each new block/line/word
    /// gets pushed onto the current parent's children stack.
    fn parse_tsv_to_regions(
        tsv: &str,
        detail: cognition_capability::DetailLevel,
    ) -> Result<Vec<Region>, OcrError> {
        use cognition_capability::DetailLevel;
        let include_words = matches!(detail, DetailLevel::Words | DetailLevel::Symbols);

        let mut blocks: Vec<Region> = Vec::new();
        let mut current_block: Option<Region> = None;
        let mut current_line: Option<Region> = None;
        // Order counters — per parent — for §18 reading-order
        // annotation.
        let mut block_order: u32 = 0;
        let mut line_order_in_block: u32 = 0;
        let mut word_order_in_line: u32 = 0;

        for (i, row) in tsv.lines().enumerate() {
            if i == 0 && row.starts_with("level") {
                continue; // header
            }
            let cols: Vec<&str> = row.split('\t').collect();
            if cols.len() < 12 {
                continue;
            }
            let level: i32 = match cols[0].parse() {
                Ok(v) => v,
                Err(_) => continue,
            };
            let left: f32 = cols[6].parse().unwrap_or(0.0);
            let top: f32 = cols[7].parse().unwrap_or(0.0);
            let width: f32 = cols[8].parse().unwrap_or(0.0);
            let height: f32 = cols[9].parse().unwrap_or(0.0);
            let conf: f32 = cols[10].parse().unwrap_or(-1.0);
            let text = cols[11..].join("\t"); // handles rare tabs in text

            let bounds = cognition_capability::OcrRect::new(left, top, width, height);
            let confidence = super::linked_conf_normalize(conf);

            match level {
                2 => {
                    // New block. Close the previous one.
                    if let Some(mut prev) = current_block.take() {
                        if let Some(line) = current_line.take() {
                            prev.children.push(line);
                        }
                        blocks.push(prev);
                    }
                    current_block = Some(Region {
                        kind: RegionKind::Block,
                        bounds,
                        text: String::new(),
                        confidence,
                        order: Some(block_order),
                        children: Vec::new(),
                    });
                    block_order += 1;
                    line_order_in_block = 0;
                }
                4 => {
                    // New line. Close the previous one.
                    if let Some(prev_line) = current_line.take() {
                        if let Some(block) = current_block.as_mut() {
                            block.children.push(prev_line);
                        }
                    }
                    current_line = Some(Region {
                        kind: RegionKind::Line,
                        bounds,
                        text: String::new(),
                        confidence,
                        order: Some(line_order_in_block),
                        children: Vec::new(),
                    });
                    line_order_in_block += 1;
                    word_order_in_line = 0;
                }
                5 if include_words && !text.trim().is_empty() => {
                    // Word — attach to current line.
                    let word = Region {
                        kind: RegionKind::Word,
                        bounds,
                        text: text.clone(),
                        confidence,
                        order: Some(word_order_in_line),
                        children: Vec::new(),
                    };
                    word_order_in_line += 1;
                    if let Some(line) = current_line.as_mut() {
                        // Append to line.text with a space between words.
                        if !line.text.is_empty() {
                            line.text.push(' ');
                        }
                        line.text.push_str(&text);
                        line.children.push(word);
                    }
                }
                _ => {}
            }
        }
        // Close the last line + block.
        if let Some(line) = current_line.take() {
            if let Some(block) = current_block.as_mut() {
                block.children.push(line);
            }
        }
        if let Some(block) = current_block.take() {
            blocks.push(block);
        }

        // Populate each block's `text` field from its lines'
        // text (§19 redundancy).
        for block in &mut blocks {
            let mut buf = String::new();
            for (i, line) in block.children.iter().enumerate() {
                if i > 0 {
                    buf.push('\n');
                }
                buf.push_str(&line.text);
            }
            block.text = buf;
        }
        Ok(blocks)
    }
}

/// §17 confidence normalization: Tesseract TSV emits -1.0 for
/// "no confidence at this level" (typically block/line rows);
/// 0..100 for words. Any value outside `[0, 100]` maps to
/// `None`.
#[cfg(feature = "linked")]
fn linked_conf_normalize(raw: f32) -> Option<f32> {
    if !raw.is_finite() || raw < 0.0 || raw > 100.0 {
        return None;
    }
    Some((raw / 100.0).clamp(0.0, 1.0))
}

#[cfg(feature = "linked")]
impl Ocr for TesseractOcr {
    fn recognize_text(&self, image: &Image) -> Result<String, OcrError> {
        linked::do_recognize_text(self, image)
    }

    fn recognize(
        &self,
        image: &Image,
        options: RecognizeOptions,
    ) -> Result<Document, OcrError> {
        linked::do_recognize(self, image, options)
    }
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_capability::{Image, PixelFormat};

    fn tiny_image() -> Image {
        Image::new(50, 20, PixelFormat::Rgb8, vec![255u8; 50 * 20 * 3])
    }

    #[cfg(not(feature = "linked"))]
    #[test]
    fn unlinked_build_recognize_text_returns_backend_unavailable() {
        let engine = TesseractOcr::new();
        let img = tiny_image();
        match engine.recognize_text(&img) {
            Ok(_) => panic!("expected BackendUnavailable on unlinked build"),
            Err(OcrError::BackendUnavailable(msg)) => {
                assert!(msg.contains("linked"), "expected 'linked' in msg: {msg}");
            }
            Err(other) => panic!("expected BackendUnavailable, got {:?}", other),
        }
    }

    #[cfg(not(feature = "linked"))]
    #[test]
    fn unlinked_build_recognize_returns_backend_unavailable() {
        let engine = TesseractOcr::new();
        let img = tiny_image();
        match engine.recognize(&img, RecognizeOptions::default()) {
            Ok(_) => panic!("expected BackendUnavailable on unlinked build"),
            Err(OcrError::BackendUnavailable(_)) => { /* ok */ }
            Err(other) => panic!("expected BackendUnavailable, got {:?}", other),
        }
    }

    #[test]
    fn construction_with_default_languages() {
        let e = TesseractOcr::new().with_languages(["en", "fr"]);
        assert_eq!(e.default_languages, vec!["en", "fr"]);
    }

    #[test]
    fn is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TesseractOcr>();
    }

    #[cfg(feature = "linked")]
    #[test]
    fn language_mapping_covers_common_bcp47() {
        // Guard the ISO 639-2/T mapping table stays consistent.
        assert_eq!(linked::map_language("en"), Some("eng"));
        assert_eq!(linked::map_language("en-US"), Some("eng"));
        assert_eq!(linked::map_language("fr"), Some("fra"));
        assert_eq!(linked::map_language("zh-Hans"), Some("chi_sim"));
        assert_eq!(linked::map_language("bogus-tag"), None);
    }

    // Real OCR round-trip tests belong in tests/ as an
    // integration test — they require language data files
    // (tessdata) to be discoverable at runtime, which brew's
    // installation places at
    // /opt/homebrew/share/tessdata. The unit test suite
    // deliberately stays offline / no-fixture.
}
