//! Piper-on-Girder Phase 2 — Phonemize guest wasm actor.
//!
//! Turn-actor. Text-in, IPA-phonemes-out over the mailbox.
//! Phase-2 skeleton: identity stub (returns the input text
//! verbatim as its "phonemes") so the pipeline shape works
//! end-to-end; a follow-on swaps in a real espeak-ng-backed
//! phonemizer.
//!
//! Wire format (hand-framed little-endian, matching warm-
//! session-actor's discipline):
//!
//! ```text
//! phonemize request payload:
//!   u32       sentence_id
//!   u32       text_utf8_len
//!   u8 * n    text (UTF-8)
//!
//! phonemize reply payload:
//!   u32       sentence_id
//!   u32       phonemes_utf8_len
//!   u8 * n    phonemes (UTF-8)
//!
//! release: empty payload both ways.
//! ```

#![allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "phonemize-actor",
        path: "wit",
        generate_all,
    });
}

use std::sync::Mutex;

use bindings::exports::girder::actor::turn::{ActorError, Guest, Message};

struct State {
    /// BCP-47 tag stashed at init time. Not consulted by the
    /// identity stub; a real espeak-ng-backed variant would
    /// use it to pick the voice.
    language: String,
    /// Backend id — `"espeak-ng"`, `"piper"`, `"g2p"`, ...
    /// Only `"identity"` is honoured in the skeleton.
    backend: String,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

struct Component;

impl Guest for Component {
    fn init(args: Vec<u8>) -> Result<(), ActorError> {
        let (language, backend) = decode_init_args(&args)?;
        *STATE.lock().unwrap() = Some(State { language, backend });
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        match msg.message_type.as_str() {
            "phonemize" => handle_phonemize(&msg.payload),
            "release" => handle_release(),
            other => Err(ActorError::InvalidMessage(format!(
                "phonemize-actor: unknown message-type {other:?}"
            ))),
        }
    }
}

fn handle_phonemize(payload: &[u8]) -> Result<Vec<u8>, ActorError> {
    let guard = STATE.lock().unwrap();
    let state = guard.as_ref().ok_or_else(|| {
        ActorError::InvalidMessage("state uninitialised — init() never ran".into())
    })?;

    let (sentence_id, text) = decode_phonemize_request(payload)?;

    // Identity stub — return the input text verbatim. A real
    // espeak-ng-backed variant would call into a phonemizer
    // library here + return IPA. Kept deterministic so
    // downstream actors have predictable input during Phase 2
    // pipeline bring-up.
    let phonemes = phonemize_stub(&text, &state.backend, &state.language);
    Ok(encode_phonemize_reply(sentence_id, &phonemes))
}

fn handle_release() -> Result<Vec<u8>, ActorError> {
    *STATE.lock().unwrap() = None;
    Ok(Vec::new())
}

// ── stub phonemizer ───────────────────────────────────────

/// Placeholder that returns text unchanged. Sits behind the
/// same interface a real phonemizer would occupy so a swap-in
/// is a matter of replacing this function body.
pub fn phonemize_stub(text: &str, _backend: &str, _language: &str) -> String {
    text.to_string()
}

// ── payload framing ───────────────────────────────────────

/// init args = `language_utf8_len: u32, language_bytes,
/// backend_utf8_len: u32, backend_bytes`.
pub fn decode_init_args(bytes: &[u8]) -> Result<(String, String), ActorError> {
    let mut cursor = 0usize;
    let language = read_utf8(bytes, &mut cursor)?;
    let backend = read_utf8(bytes, &mut cursor)?;
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "phonemize-actor init: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok((language, backend))
}

pub fn decode_phonemize_request(bytes: &[u8]) -> Result<(u32, String), ActorError> {
    let mut cursor = 0usize;
    let sentence_id = read_u32(bytes, &mut cursor)?;
    let text = read_utf8(bytes, &mut cursor)?;
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "phonemize request: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok((sentence_id, text))
}

pub fn encode_phonemize_reply(sentence_id: u32, phonemes: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + phonemes.len());
    out.extend_from_slice(&sentence_id.to_le_bytes());
    let bytes = phonemes.as_bytes();
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
    out
}

pub fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, ActorError> {
    let end = *cursor + 4;
    if end > bytes.len() {
        return Err(ActorError::InvalidMessage("payload truncated".into()));
    }
    let v = u32::from_le_bytes(bytes[*cursor..end].try_into().unwrap());
    *cursor = end;
    Ok(v)
}

pub fn read_utf8(bytes: &[u8], cursor: &mut usize) -> Result<String, ActorError> {
    let n = read_u32(bytes, cursor)? as usize;
    let end = *cursor + n;
    if end > bytes.len() {
        return Err(ActorError::InvalidMessage("utf8 payload truncated".into()));
    }
    let s = std::str::from_utf8(&bytes[*cursor..end])
        .map_err(|e| ActorError::InvalidMessage(format!("bad utf8: {e}")))?
        .to_string();
    *cursor = end;
    Ok(s)
}

/// Encode init args — mirror of `decode_init_args`, exported
/// so the native driver can hand-frame the payload without
/// re-implementing the shape.
pub fn encode_init_args(language: &str, backend: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + language.len() + backend.len());
    let lb = language.as_bytes();
    out.extend_from_slice(&(lb.len() as u32).to_le_bytes());
    out.extend_from_slice(lb);
    let bb = backend.as_bytes();
    out.extend_from_slice(&(bb.len() as u32).to_le_bytes());
    out.extend_from_slice(bb);
    out
}

/// Encode a phonemize request — mirror of
/// `decode_phonemize_request`.
pub fn encode_phonemize_request(sentence_id: u32, text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + text.len());
    out.extend_from_slice(&sentence_id.to_le_bytes());
    let tb = text.as_bytes();
    out.extend_from_slice(&(tb.len() as u32).to_le_bytes());
    out.extend_from_slice(tb);
    out
}

/// Decode a phonemize reply — mirror of
/// `encode_phonemize_reply`.
pub fn decode_phonemize_reply(bytes: &[u8]) -> Result<(u32, String), ActorError> {
    let mut cursor = 0usize;
    let sentence_id = read_u32(bytes, &mut cursor)?;
    let phonemes = read_utf8(bytes, &mut cursor)?;
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "phonemize reply: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok((sentence_id, phonemes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_is_identity() {
        assert_eq!(phonemize_stub("hello world", "identity", "en-us"), "hello world");
    }

    #[test]
    fn init_args_round_trip() {
        let bytes = encode_init_args("en-us", "espeak-ng");
        let (lang, backend) = decode_init_args(&bytes).unwrap();
        assert_eq!(lang, "en-us");
        assert_eq!(backend, "espeak-ng");
    }

    #[test]
    fn phonemize_request_round_trip() {
        let bytes = encode_phonemize_request(42, "hello");
        let (id, text) = decode_phonemize_request(&bytes).unwrap();
        assert_eq!(id, 42);
        assert_eq!(text, "hello");
    }

    #[test]
    fn phonemize_reply_round_trip() {
        let bytes = encode_phonemize_reply(7, "həˈloʊ");
        let (id, phon) = decode_phonemize_reply(&bytes).unwrap();
        assert_eq!(id, 7);
        assert_eq!(phon, "həˈloʊ");
    }

    #[test]
    fn decode_trailing_bytes_error() {
        let mut bytes = encode_phonemize_request(1, "hi");
        bytes.push(0xFF);
        assert!(matches!(
            decode_phonemize_request(&bytes),
            Err(ActorError::InvalidMessage(_))
        ));
    }

    #[test]
    fn decode_truncated_utf8_error() {
        let bytes = &[0x01, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, b'h', b'i'];
        // sentence_id=1, then utf8_len=5 but only 2 bytes present.
        assert!(matches!(
            decode_phonemize_request(bytes),
            Err(ActorError::InvalidMessage(_))
        ));
    }
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
