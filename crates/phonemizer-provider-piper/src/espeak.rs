// Thin Rust FFI over the espeak-ng subset the phonemizer needs.
// See vendor/include/espeak-ng/speak_lib.h for the C signatures.
//
// The three-call surface for text-to-IPA:
//   espeak_Initialize(AUDIO_OUTPUT_SYNCHRONOUS, 0, data_path, options)
//   espeak_SetVoiceByName("en-us")
//   espeak_TextToPhonemes(&text, textmode, phonememode)
//
// phonememode bits (from speak_lib.h §520):
//   bit 1        1 = IPA (UTF-8), 0 = eSpeak's ASCII names
//   bit 7        1 = use bits 8..23 as an inter-phoneme tie
//   bits 8..23   separator character between phoneme names
//
// piper-phonemize passes 0x02 — IPA, no separator, no tie — which is what
// the JS reference produces for our baseline sentence. We match that.

#![allow(dead_code)]

use core::ffi::{c_char, c_int, c_void};

pub const AUDIO_OUTPUT_SYNCHRONOUS: c_int = 2;
pub const ESPEAK_CHARS_UTF8: c_int = 1;
pub const ESPEAK_PHONEMES_IPA: c_int = 0x02;

// espeak_Initialize returns sample rate in Hz on success, -1 on error.
// path: directory that *contains* an `espeak-ng-data/` subdirectory.
unsafe extern "C" {
    pub fn espeak_Initialize(
        output: c_int,
        buflength: c_int,
        path: *const c_char,
        options: c_int,
    ) -> c_int;

    pub fn espeak_SetVoiceByName(name: *const c_char) -> c_int;

    // textptr is an in/out parameter — on return points at the next chunk of
    // untranslated text, or NULL on end. Returned pointer is a static buffer
    // owned by espeak-ng and stable until the next call.
    pub fn espeak_TextToPhonemes(
        textptr: *mut *const c_void,
        textmode: c_int,
        phonememode: c_int,
    ) -> *const c_char;

    // Version of espeak_TextToPhonemes that also returns the clause
    // terminator (e.g., CLAUSE_INTONATION_FULL_STOP). This is what piper
    // uses to preserve `. , ? !` between per-sentence IPA fragments in
    // its return value; espeak_TextToPhonemes on its own would silently
    // drop that terminating punctuation.
    pub fn espeak_TextToPhonemesWithTerminator(
        textptr: *mut *const c_void,
        textmode: c_int,
        phonememode: c_int,
        terminator: *mut c_int,
    ) -> *const c_char;

    pub fn espeak_Terminate() -> c_int;
}

// Clause-terminator flags from src/libespeak-ng/translate.h. Piper
// masks the returned terminator with 0x000FFFFF (keeping pause length
// + intonation + phrase type, dropping the top nybble that carries
// extras like TYPE_EOF and TYPE_VOICE_CHANGE) and then compares against
// exact CLAUSE_XXX constants. We reproduce that mapping here so our
// per-fragment punctuation matches piper's byte-for-byte.
pub const CLAUSE_INTONATION_FULL_STOP: c_int = 0x00000000;
pub const CLAUSE_INTONATION_COMMA: c_int = 0x00001000;
pub const CLAUSE_INTONATION_QUESTION: c_int = 0x00002000;
pub const CLAUSE_INTONATION_EXCLAMATION: c_int = 0x00003000;
pub const CLAUSE_TYPE_SENTENCE: c_int = 0x00080000;
pub const CLAUSE_TYPE_CLAUSE: c_int = 0x00040000;

// From src/libespeak-ng/translate.h — verbatim shape of the punctuation
// terminators. Match piper's `punctuation == CLAUSE_XXX` checks.
pub const CLAUSE_PERIOD: c_int = 40 | CLAUSE_INTONATION_FULL_STOP | CLAUSE_TYPE_SENTENCE;
pub const CLAUSE_QUESTION: c_int = 40 | CLAUSE_INTONATION_QUESTION | CLAUSE_TYPE_SENTENCE;
pub const CLAUSE_EXCLAMATION: c_int = 45 | CLAUSE_INTONATION_EXCLAMATION | CLAUSE_TYPE_SENTENCE;
pub const CLAUSE_COMMA: c_int = 20 | CLAUSE_INTONATION_COMMA | CLAUSE_TYPE_CLAUSE;
pub const CLAUSE_COLON: c_int = 30 | CLAUSE_INTONATION_FULL_STOP | CLAUSE_TYPE_CLAUSE;
pub const CLAUSE_SEMICOLON: c_int = 30 | CLAUSE_INTONATION_COMMA | CLAUSE_TYPE_CLAUSE;

pub const CLAUSE_PUNCTUATION_MASK: c_int = 0x000F_FFFF;

/// Piper-parity mapping: for each `terminator` bitfield returned by
/// espeak_TextToPhonemesWithTerminator, produce the exact punctuation
/// (and trailing-space, if any) piper-phonemize appends to the IPA
/// fragment. CLAUSE_EOF, CLAUSE_NONE, and CLAUSE_PARAGRAPH deliberately
/// fall through — piper doesn't push punctuation for them.
///
/// Returns a `&'static str` for zero-alloc concatenation.
pub fn terminator_punctuation(terminator: c_int) -> &'static str {
    match terminator & CLAUSE_PUNCTUATION_MASK {
        v if v == CLAUSE_PERIOD => ".",
        v if v == CLAUSE_QUESTION => "?",
        v if v == CLAUSE_EXCLAMATION => "!",
        v if v == CLAUSE_COMMA => ", ",
        v if v == CLAUSE_COLON => ": ",
        v if v == CLAUSE_SEMICOLON => "; ",
        _ => "",
    }
}

/// Piper starts a new sentence buffer after any terminator that carries
/// CLAUSE_TYPE_SENTENCE — period, question, exclamation, EOF, paragraph.
/// The per-sentence buffers get joined with a single space by the JS
/// binding (`sentences.join(' ')`), so we mirror that at the fragment
/// level: emit a space between sentence-terminated fragments only.
pub fn is_sentence_break(terminator: c_int) -> bool {
    terminator & CLAUSE_TYPE_SENTENCE == CLAUSE_TYPE_SENTENCE
}
