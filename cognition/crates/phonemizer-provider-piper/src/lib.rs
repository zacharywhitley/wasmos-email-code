// phonemizer-provider-piper — the WasmOS provider component that satisfies
// `tegmentum:inflect/phonemizer`. Started life as a Milestone 7.3 stopgap
// with a hardcoded phrase table (see git history at commit 5b61e5a);
// Milestone 4.6's spike replaces the table with a real espeak-ng-in-wasm
// build linked in via wasi-sdk 33.0.
//
// Static build recipe for `libespeak-ng.a` + `libucd.a` (vendored under
// `vendor/lib/`) is documented in `build.rs`. The Rust FFI surface lives
// in `src/espeak.rs`.
//
// Data-blob strategy: espeak-ng needs a ~800 KB `espeak-ng-data/` tree
// (phondata + phontab + phonindex + intonations + en_dict + lang/gmw/en +
// voices/!v/*). `include_bytes!` embeds the tree into the wasm binary and
// `write_data_to_fs()` streams it out to a WASI-writable prefix
// (`/espeak-ng-data/`) at first-`phonemize()`-call time. The runtime
// preopens a writable dir at that mount point; see the M4.6 spike report
// in docs/ for the corresponding embedder wiring.

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "phonemizer-provider",
        path: "../../wit",
        generate_all,
    });
}

mod espeak;

// -- WasmOS provider-manifest custom section ---------------------------
// ADR-0001 (Decided #3): WasmOS's resolver reads a `wasmos-provider-manifest`
// blob from whichever carrier a component ships it in. For a `.wasm`
// component that carrier is a Wasm custom section named
// `wasmos-provider-manifest`. `#[link_section]` on the wasm32 target
// places `static` bytes verbatim into a Wasm custom section whose name
// is the section name; `#[used]` blocks dead-code elimination.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::inflect::phonemizer::Guest;

struct Component;

// ---------------------------------------------------------------------------
// wasm32-only espeak-ng path.
// ---------------------------------------------------------------------------

#[cfg(target_family = "wasm")]
mod wasm_impl {
    use super::espeak;
    use core::ffi::{c_char, c_void};
    use std::ffi::{CStr, CString};
    use std::sync::Once;

    static INIT: Once = Once::new();
    static mut INIT_OK: bool = false;

    /// Extract the espeak-ng-data tree from the embedded blob into
    /// `/espeak-ng-data/` on the first call, then hand espeak-ng a
    /// data-root pointer of "/" (espeak-ng appends `/espeak-ng-data`
    /// itself).
    ///
    /// The blob is produced at build time from a native espeak-ng build's
    /// data output (see docs/milestone-4-6-spike.md for the recipe).
    fn ensure_init() -> Result<(), String> {
        INIT.call_once(|| {
            if let Err(e) = write_data_files() {
                eprintln!("espeak-ng: failed to write data files: {e}");
                return;
            }
            // path=NULL would trigger espeak-ng's fallback lookup order
            // (ESPEAK_DATA_PATH env, then $HOME/espeak-ng-data, then the
            // hardcoded install prefix); we pass "/" explicitly so the
            // exact filesystem layout we just wrote is what it reads.
            let root = CString::new("/").unwrap();
            let rate = unsafe {
                espeak::espeak_Initialize(
                    espeak::AUDIO_OUTPUT_SYNCHRONOUS,
                    0,
                    root.as_ptr(),
                    0x8000, // DONT_EXIT — we're a library, don't exit()
                )
            };
            if rate < 0 {
                eprintln!("espeak-ng: espeak_Initialize returned {rate}");
                return;
            }
            let voice = CString::new("en-us").unwrap();
            let vret = unsafe { espeak::espeak_SetVoiceByName(voice.as_ptr()) };
            if vret != 0 {
                eprintln!("espeak-ng: espeak_SetVoiceByName returned {vret}");
                return;
            }
            unsafe { INIT_OK = true; }
        });
        if unsafe { INIT_OK } {
            Ok(())
        } else {
            Err("espeak-ng initialization failed (see stderr for details)".into())
        }
    }

    /// Extract the embedded data tree to `/espeak-ng-data/` on the WASI
    /// preopened filesystem. Idempotent — checks for phondata's presence
    /// first.
    ///
    /// The presence check goes through `File::open` rather than
    /// `Path::exists`. Both wasi paths cognition ships today wire up
    /// `descriptor.open-at` on the filesystem view, but only the native
    /// wasmtime-wasi path (the `-wasmos-linked` embedders, and the
    /// `-wasmos-host` embedders before their Q3 dep-discipline
    /// retirement) implements `descriptor.stat-at` — the
    /// wasi-p2-filesystem-cm shim used by adopt-mode leaves that leaf
    /// `unimplemented!()`. Using `open-at` for the probe means the same
    /// short-circuit works on both hosts: a pre-mounted read-only
    /// `/espeak-ng-data` on adopt-mode reports "already there" and we
    /// skip straight to `espeak_Initialize`, while the native path's
    /// empty scratch preopen falls through to the extraction loop as
    /// before.
    fn write_data_files() -> std::io::Result<()> {
        use std::path::Path;
        let target = Path::new("/espeak-ng-data");
        if std::fs::File::open(target.join("phondata")).is_ok() {
            return Ok(());
        }
        for (name, bytes) in embedded_data::FILES {
            let path = target.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, bytes)?;
        }
        Ok(())
    }

    /// Piper-compatible phonemize: call espeak_TextToPhonemesWithTerminator
    /// in a loop, group per-sentence fragments together (comma / colon /
    /// semicolon are within a sentence; period / question / exclamation
    /// end one), then join sentences with a single space. Matches
    /// piper-phonemize's `phonemize_eSpeak` in
    /// piper-phonemize/src/phonemize.cpp lines 41–130.
    ///
    /// Flags match piper:
    ///   textmode = espeakCHARS_UTF8
    ///   phonememode = 0x02 (IPA, no separator, no tie)
    pub fn phonemize(text: &str) -> Result<String, String> {
        ensure_init()?;

        let c_text = CString::new(text).map_err(|e| format!("interior NUL in input: {e}"))?;
        let mut ptr: *const c_void = c_text.as_ptr() as *const c_void;
        let mut sentences: Vec<String> = Vec::new();
        let mut current = String::new();

        loop {
            let mut terminator: core::ffi::c_int = 0;
            let raw = unsafe {
                espeak::espeak_TextToPhonemesWithTerminator(
                    &mut ptr,
                    espeak::ESPEAK_CHARS_UTF8,
                    espeak::ESPEAK_PHONEMES_IPA,
                    &mut terminator,
                )
            };

            if !raw.is_null() {
                let chunk = unsafe { CStr::from_ptr(raw as *const c_char) };
                let s = chunk
                    .to_str()
                    .map_err(|e| format!("non-UTF8 from espeak-ng: {e}"))?;
                current.push_str(s);
            }
            current.push_str(espeak::terminator_punctuation(terminator));

            if espeak::is_sentence_break(terminator) {
                // Trim any trailing space piper's post-comma push would
                // leave lying around at the end of a sentence — piper
                // never adds one on sentence boundaries but a mixed
                // "…, more." would have consumed the space earlier.
                let s = std::mem::take(&mut current);
                if !s.is_empty() {
                    sentences.push(s);
                }
            }
            if ptr.is_null() {
                break;
            }
        }
        // Any trailing fragment (input that ended mid-clause with no
        // sentence-terminating terminator, e.g. a bare word) becomes its
        // own sentence, matching piper's flush at the end of the loop.
        if !current.is_empty() {
            sentences.push(current);
        }

        Ok(sentences.join(" "))
    }

    // Embedded data blob generated by build.rs.
    mod embedded_data {
        include!(concat!(env!("OUT_DIR"), "/embedded_data.rs"));
    }
}

impl Guest for Component {
    fn phonemize(text: String) -> Result<String, String> {
        #[cfg(target_family = "wasm")]
        {
            wasm_impl::phonemize(&text)
        }
        #[cfg(not(target_family = "wasm"))]
        {
            // Native host builds (cargo test on the host) don't have the
            // wasi-sdk-linked archives — fall back to the M7.3 phrase
            // table so the unit tests still exercise the WIT boundary.
            let _ = text;
            Err("native cargo test: espeak-ng linkage is wasm32-only; use `cargo component build`".into())
        }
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
    // These tests run on the host (`cargo test`) and exercise the pure
    // terminator-mapping logic without touching FFI. The espeak-ng
    // integration itself is exercised by tests/*.rs in the wasmos
    // embedder (which runs the composed .wasm). The retired
    // `crates/inflect-component-wasmos-host/examples/` also carried a
    // parity script that diffed our output against piper-phonemize on
    // a fixture set; it went away with that crate in the Q3
    // dep-discipline revisit and has no `-wasmos-linked` equivalent
    // today.

    use crate::espeak::*;

    #[test]
    fn terminator_punctuation_matches_piper_mapping() {
        assert_eq!(terminator_punctuation(CLAUSE_PERIOD), ".");
        assert_eq!(terminator_punctuation(CLAUSE_QUESTION), "?");
        assert_eq!(terminator_punctuation(CLAUSE_EXCLAMATION), "!");
        assert_eq!(terminator_punctuation(CLAUSE_COMMA), ", ");
        assert_eq!(terminator_punctuation(CLAUSE_COLON), ": ");
        assert_eq!(terminator_punctuation(CLAUSE_SEMICOLON), "; ");
    }

    #[test]
    fn terminator_punctuation_ignores_top_nybble_of_terminator() {
        // CLAUSE_EOF = CLAUSE_PERIOD | CLAUSE_TYPE_EOF (0x00010000).
        // Piper's mask discards the type-EOF bit before comparing to
        // CLAUSE_PERIOD, so both should map to "." — actually no:
        // CLAUSE_TYPE_EOF is inside the 0x000F0000 phrase-type mask,
        // so it stays after the 0x000FFFFF mask and CLAUSE_PERIOD does
        // NOT match. Piper deliberately omits punctuation at EOF.
        const CLAUSE_TYPE_EOF: core::ffi::c_int = 0x00010000;
        let eof = CLAUSE_PERIOD | CLAUSE_TYPE_EOF;
        assert_eq!(
            terminator_punctuation(eof),
            "",
            "piper suppresses punctuation on the EOF sentinel"
        );
    }

    #[test]
    fn terminator_punctuation_unknown_terminator_returns_empty() {
        // CLAUSE_NONE (0 | INTONATION_NONE | TYPE_NONE) — an
        // internal sentinel espeak uses for "no clause boundary here".
        assert_eq!(terminator_punctuation(0x00004000), "");
    }

    #[test]
    fn is_sentence_break_detects_sentence_terminators() {
        assert!(is_sentence_break(CLAUSE_PERIOD));
        assert!(is_sentence_break(CLAUSE_QUESTION));
        assert!(is_sentence_break(CLAUSE_EXCLAMATION));
    }

    #[test]
    fn is_sentence_break_ignores_clause_terminators() {
        assert!(!is_sentence_break(CLAUSE_COMMA));
        assert!(!is_sentence_break(CLAUSE_COLON));
        assert!(!is_sentence_break(CLAUSE_SEMICOLON));
    }

    #[test]
    fn is_sentence_break_matches_on_eof() {
        // CLAUSE_EOF still carries CLAUSE_TYPE_SENTENCE — piper flushes
        // the current sentence buffer on EOF the same way it does on a
        // period. Our is_sentence_break must agree.
        const CLAUSE_TYPE_EOF: core::ffi::c_int = 0x00010000;
        assert!(is_sentence_break(CLAUSE_PERIOD | CLAUSE_TYPE_EOF));
    }
}
