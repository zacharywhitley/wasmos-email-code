//! Piper-on-Girder Phase 2 — Driver guest wasm actor.
//!
//! Client-facing orchestration surface. Turn-actor.
//! Splits inbound text into sentences + hands a plan back to
//! the native piper-actor-driver runner, which fans the plan
//! out across the phonemize / id-build / warm-session /
//! stitcher pipeline.
//!
//! Why split here vs in the runner: sentence splitting is
//! deterministic UTF-8 work with clear test boundaries; a
//! future Phase 3 pluggable per-language splitter (Chinese,
//! Japanese, Arabic) lands here without touching runner code.
//!
//! Wire format (hand-framed little-endian):
//!
//! ```text
//! init args:
//!   u32       voice_name_utf8_len
//!   u8 * n    voice_name (UTF-8)
//!   u32       model_dir_utf8_len
//!   u8 * n    model_dir (UTF-8)
//!   u32       language_utf8_len
//!   u8 * n    language (UTF-8)
//!   u32       warm_session_pool_size
//!
//! synthesize request payload:
//!   u32       text_utf8_len
//!   u8 * n    text (UTF-8)
//!
//! synthesize reply payload (variant discriminator = first byte):
//!   0x01 plan:
//!     u32       sentence_count
//!     For each sentence:
//!       u32     text_utf8_len
//!       u8 * n  text (UTF-8)
//!   0x02 aborted:  (empty tail)
//!   0x03 released: (empty tail)
//!   0x04 error:
//!     u32       msg_utf8_len
//!     u8 * n    msg (UTF-8)
//!
//! abort / release request payload: empty.
//! ```

#![allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "driver-actor",
        path: "wit",
        generate_all,
    });
}

use std::sync::Mutex;

use bindings::exports::girder::actor::turn::{ActorError, Guest, Message};

pub const REPLY_PLAN: u8 = 0x01;
pub const REPLY_ABORTED: u8 = 0x02;
pub const REPLY_RELEASED: u8 = 0x03;
pub const REPLY_ERROR: u8 = 0x04;

/// Init config captured from the driver spawn.
#[derive(Debug, Clone, PartialEq)]
pub struct DriverConfig {
    pub voice_name: String,
    pub model_dir: String,
    pub language: String,
    pub warm_session_pool_size: u32,
}

struct State {
    config: DriverConfig,
    /// Sentence count of the current in-flight synthesize
    /// (or 0 if idle). The native runner tracks progress
    /// externally; this is here so an `abort` reply can
    /// echo the count that got cancelled.
    in_flight_sentences: u32,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

struct Component;

impl Guest for Component {
    fn init(args: Vec<u8>) -> Result<(), ActorError> {
        let config = decode_init_args(&args)?;
        *STATE.lock().unwrap() = Some(State {
            config,
            in_flight_sentences: 0,
        });
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        match msg.message_type.as_str() {
            "synthesize" => handle_synthesize(&msg.payload),
            "abort" => handle_abort(),
            "release" => handle_release(),
            other => Err(ActorError::InvalidMessage(format!(
                "driver-actor: unknown message-type {other:?}"
            ))),
        }
    }
}

fn handle_synthesize(payload: &[u8]) -> Result<Vec<u8>, ActorError> {
    let mut guard = STATE.lock().unwrap();
    let state = guard.as_mut().ok_or_else(|| {
        ActorError::InvalidMessage("state uninitialised — init() never ran".into())
    })?;
    let text = decode_synthesize_request(payload)?;

    let sentences = split_sentences(&text);
    state.in_flight_sentences = sentences.len() as u32;
    Ok(encode_plan_reply(&sentences))
}

fn handle_abort() -> Result<Vec<u8>, ActorError> {
    if let Some(state) = STATE.lock().unwrap().as_mut() {
        state.in_flight_sentences = 0;
    }
    Ok(vec![REPLY_ABORTED])
}

fn handle_release() -> Result<Vec<u8>, ActorError> {
    *STATE.lock().unwrap() = None;
    Ok(vec![REPLY_RELEASED])
}

// ── sentence splitter ─────────────────────────────────────

/// Split `text` into sentences using naive punctuation
/// boundaries (`.`, `?`, `!`, `\n`) — same shape the
/// piper-tts-component uses in its own split step. A future
/// Phase 3 variant swaps in a per-language ICU splitter.
///
/// Empty output for an empty (or whitespace-only) input —
/// callers see a zero-sentence plan + immediately complete.
pub fn split_sentences(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        current.push(c);
        if matches!(c, '.' | '?' | '!' | '\n') {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
            current.clear();
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    out
}

// ── payload framing ───────────────────────────────────────

pub fn decode_init_args(bytes: &[u8]) -> Result<DriverConfig, ActorError> {
    let mut cursor = 0usize;
    let voice_name = read_utf8(bytes, &mut cursor)?;
    let model_dir = read_utf8(bytes, &mut cursor)?;
    let language = read_utf8(bytes, &mut cursor)?;
    let warm_session_pool_size = read_u32(bytes, &mut cursor)?;
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "driver init: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok(DriverConfig {
        voice_name,
        model_dir,
        language,
        warm_session_pool_size,
    })
}

pub fn encode_init_args(cfg: &DriverConfig) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        16 + cfg.voice_name.len() + cfg.model_dir.len() + cfg.language.len(),
    );
    write_utf8(&mut out, &cfg.voice_name);
    write_utf8(&mut out, &cfg.model_dir);
    write_utf8(&mut out, &cfg.language);
    out.extend_from_slice(&cfg.warm_session_pool_size.to_le_bytes());
    out
}

pub fn decode_synthesize_request(bytes: &[u8]) -> Result<String, ActorError> {
    let mut cursor = 0usize;
    let text = read_utf8(bytes, &mut cursor)?;
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "synthesize request: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok(text)
}

pub fn encode_synthesize_request(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + text.len());
    write_utf8(&mut out, text);
    out
}

pub fn encode_plan_reply(sentences: &[String]) -> Vec<u8> {
    let total: usize = sentences.iter().map(|s| 4 + s.len()).sum();
    let mut out = Vec::with_capacity(1 + 4 + total);
    out.push(REPLY_PLAN);
    out.extend_from_slice(&(sentences.len() as u32).to_le_bytes());
    for s in sentences {
        write_utf8(&mut out, s);
    }
    out
}

pub fn decode_plan_reply(bytes: &[u8]) -> Result<Vec<String>, ActorError> {
    if bytes.is_empty() {
        return Err(ActorError::InvalidMessage("plan reply empty".into()));
    }
    if bytes[0] != REPLY_PLAN {
        return Err(ActorError::InvalidMessage(format!(
            "plan reply: unexpected discriminator {:#x}",
            bytes[0]
        )));
    }
    let mut cursor = 1usize;
    let n = read_u32(bytes, &mut cursor)? as usize;
    let mut sentences = Vec::with_capacity(n);
    for _ in 0..n {
        sentences.push(read_utf8(bytes, &mut cursor)?);
    }
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "plan reply: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok(sentences)
}

fn write_utf8(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_empty_yields_no_sentences() {
        assert!(split_sentences("").is_empty());
        assert!(split_sentences("   \n\t  ").is_empty());
    }

    #[test]
    fn split_single_sentence_no_terminator() {
        let out = split_sentences("hello world");
        assert_eq!(out, vec!["hello world"]);
    }

    #[test]
    fn split_multiple_sentences_dot() {
        let out = split_sentences("Hello. World. How are you.");
        assert_eq!(out, vec!["Hello.", "World.", "How are you."]);
    }

    #[test]
    fn split_mixed_terminators() {
        let out = split_sentences("Wait! Are you sure? Yes.");
        assert_eq!(out, vec!["Wait!", "Are you sure?", "Yes."]);
    }

    #[test]
    fn split_trims_whitespace_between_sentences() {
        let out = split_sentences("One.    Two.   Three.");
        assert_eq!(out, vec!["One.", "Two.", "Three."]);
    }

    #[test]
    fn split_handles_newlines() {
        let out = split_sentences("line one\nline two\nline three");
        assert_eq!(out, vec!["line one", "line two", "line three"]);
    }

    #[test]
    fn split_preserves_utf8_content() {
        let out = split_sentences("Café ouvert. Bienvenue!");
        assert_eq!(out, vec!["Café ouvert.", "Bienvenue!"]);
    }

    #[test]
    fn init_args_round_trip() {
        let cfg = DriverConfig {
            voice_name: "en_US-lessac-medium".into(),
            model_dir: "/models/piper".into(),
            language: "en-us".into(),
            warm_session_pool_size: 4,
        };
        let bytes = encode_init_args(&cfg);
        assert_eq!(decode_init_args(&bytes).unwrap(), cfg);
    }

    #[test]
    fn synthesize_request_round_trip() {
        let bytes = encode_synthesize_request("Hello world.");
        assert_eq!(decode_synthesize_request(&bytes).unwrap(), "Hello world.");
    }

    #[test]
    fn plan_reply_round_trip() {
        let sentences = vec!["Hello.".to_string(), "World.".to_string()];
        let bytes = encode_plan_reply(&sentences);
        assert_eq!(decode_plan_reply(&bytes).unwrap(), sentences);
    }

    #[test]
    fn plan_reply_empty_list_is_valid() {
        let bytes = encode_plan_reply(&[]);
        assert!(decode_plan_reply(&bytes).unwrap().is_empty());
    }

    #[test]
    fn plan_reply_bad_discriminator_errors() {
        assert!(matches!(
            decode_plan_reply(&[0xEE, 0, 0, 0, 0]),
            Err(ActorError::InvalidMessage(_))
        ));
    }
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
