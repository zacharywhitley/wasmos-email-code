// ocr-model-provider-static — reference implementation of the
// tegmentum:ocr-model-provider seam. Serves a single build-time-
// embedded `eng.traineddata` blob and returns not-found for every
// other name. Exists to let dist/ocr.tesseract.wasm compose to a
// self-contained artifact for smoke testing; production plugs in a
// wasi-filesystem-backed / CDN-backed sibling that speaks the same
// interface.
//
// See build.rs for the fixture-location logic. Absent-fixture is not
// a build failure — the crate builds either way; the runtime call
// errors cleanly at `load("eng")` time with a helpful message
// pointing at where the fixture was expected.

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "provider",
        path: "wit",
        generate_all,
    });
}

// -- WasmOS provider-manifest custom section ---------------------------
// ADR-0001 (Decided #3) shape mirrored from
// crates/phonemizer-provider-piper/src/lib.rs. Bytes are byte-for-byte
// contents of provider-manifest.json at the crate root.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// Build-time-generated: `pub static ENG: &[u8]` + `pub static
// ENG_PATH: &str`. See build.rs.
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded_eng.rs"));
}

use bindings::exports::tegmentum::ocr_model_provider::ocr_model_provider::{Guest, ModelError};

struct Component;

impl Guest for Component {
    fn load(name: String) -> Result<Vec<u8>, ModelError> {
        // Only `"eng"` is served. Case-sensitive — Tesseract's own
        // language codes are lowercase ISO 639-3-ish, so matching
        // case-sensitively rules out silent mismatches ("ENG" is
        // definitely not the caller's intent working the way
        // Tesseract does).
        //
        // Multi-language `+`-joined strings ("eng+deu") explicitly do
        // not resolve here — the static provider only bundles one
        // language. A real provider would parse the `+` list and
        // fan out into separate byte-loads.
        if name != "eng" {
            return Err(ModelError::NotFound(format!(
                "ocr-model-provider-static only serves \"eng\"; caller asked for {name:?}"
            )));
        }

        if embedded::ENG.is_empty() {
            // Build-time fixture lookup missed. Point the caller at
            // where the file was expected so the fix is
            // straightforward — usually a `bash
            // ~/git/tesseract-wasm/scripts/fetch-fixtures.sh` run.
            return Err(ModelError::ReadFailed(format!(
                "eng.traineddata blob is empty in this build; \
                 expected file at {expected}. Run \
                 `bash ~/git/tesseract-wasm/scripts/fetch-fixtures.sh` \
                 or set OCR_MODEL_PROVIDER_STATIC_ENG_PATH and rebuild.",
                expected = embedded::ENG_PATH,
            )));
        }

        // `to_vec` copies once at the WIT boundary — the returned
        // `list<u8>` is caller-owned and needs its own allocation.
        // A future resource-based variant of this interface would
        // avoid the copy, but not today.
        Ok(embedded::ENG.to_vec())
    }
}

// See crates/embed-component/src/lib.rs for the full rationale — the
// wit-bindgen `export!` macro's `#[export_name]` stubs sit inside a
// `const _: () = { ... }` that the native linker doesn't retain, so
// rustc's cdylib `-u <symbol>` flags become `<initial-undefines>` on
// macOS. Gating on `target_arch = "wasm32"` keeps the wasm build
// byte-identical while unbreaking the native cdylib link.
#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_language_returns_not_found() {
        let out = Component::load("nonesuch".into());
        assert!(matches!(out, Err(ModelError::NotFound(_))));
    }

    #[test]
    fn multi_language_string_returns_not_found() {
        // The static provider does not attempt to fan out `+`-joined
        // language lists; that's a real-provider concern.
        let out = Component::load("eng+deu".into());
        assert!(matches!(out, Err(ModelError::NotFound(_))));
    }

    #[test]
    fn eng_returns_bytes_or_read_failed() {
        // Depending on whether the sibling repo's fixture was staged
        // at build time, this is either the traineddata blob (thousands
        // of bytes) or a ReadFailed with a fix-it message.
        match Component::load("eng".into()) {
            Ok(bytes) => {
                // Real Tesseract eng.traineddata is comfortably > 100 KB.
                // A file corrupted-to-empty upstream would show as a
                // ReadFailed at the WIT boundary, not a suspiciously
                // small blob here.
                assert!(
                    bytes.len() > 100_000,
                    "eng.traineddata suspiciously small: {} bytes",
                    bytes.len()
                );
            }
            Err(ModelError::ReadFailed(msg)) => {
                assert!(
                    msg.contains("eng.traineddata"),
                    "unexpected ReadFailed payload: {msg}"
                );
            }
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
}
