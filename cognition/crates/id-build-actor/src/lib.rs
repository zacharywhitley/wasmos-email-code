//! Piper-on-Girder Phase 2 — Id-build guest wasm actor.
//!
//! Turn-actor. Phoneme string → the three tensors the
//! Warm-Session actor feeds to ORT (input-ids, input-lengths,
//! scales).
//!
//! Phase 2 skeleton: byte-cast stub (each UTF-8 byte of the
//! phoneme string becomes its own id; lengths = ids count;
//! scales = Piper's canonical [0.667, 1.0, 0.8]). A follow-on
//! swaps in a real static-table lookup keyed by voice-name.
//!
//! Wire format (hand-framed little-endian):
//!
//! ```text
//! init args:
//!   u32       voice_name_utf8_len
//!   u8 * n    voice_name (UTF-8)
//!
//! build request payload:
//!   u32       sentence_id
//!   u32       phonemes_utf8_len
//!   u8 * n    phonemes (UTF-8)
//!
//! build reply payload:
//!   u32       sentence_id
//!   u32       ids_count
//!   i64 * n   input_ids
//!   u32       lengths_count
//!   i64 * n   input_lengths
//!   u32       scales_count
//!   f32 * n   scales
//!
//! release: empty payload both ways.
//! ```

#![allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "id-build-actor",
        path: "wit",
        generate_all,
    });
}

use std::sync::Mutex;

use bindings::exports::girder::actor::turn::{ActorError, Guest, Message};

struct State {
    /// Voice bundle identifier — the id-build lookup key
    /// once real static-table wire lands. Held for the future
    /// swap-in; the skeleton doesn't consult it.
    voice_name: String,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

struct Component;

impl Guest for Component {
    fn init(args: Vec<u8>) -> Result<(), ActorError> {
        let voice_name = decode_init_args(&args)?;
        *STATE.lock().unwrap() = Some(State { voice_name });
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        match msg.message_type.as_str() {
            "build" => handle_build(&msg.payload),
            "release" => handle_release(),
            other => Err(ActorError::InvalidMessage(format!(
                "id-build-actor: unknown message-type {other:?}"
            ))),
        }
    }
}

fn handle_build(payload: &[u8]) -> Result<Vec<u8>, ActorError> {
    let guard = STATE.lock().unwrap();
    let _state = guard.as_ref().ok_or_else(|| {
        ActorError::InvalidMessage("state uninitialised — init() never ran".into())
    })?;
    let (sentence_id, phonemes) = decode_build_request(payload)?;

    let (input_ids, input_lengths, scales) = build_stub(&phonemes);
    Ok(encode_build_reply(sentence_id, &input_ids, &input_lengths, &scales))
}

fn handle_release() -> Result<Vec<u8>, ActorError> {
    *STATE.lock().unwrap() = None;
    Ok(Vec::new())
}

// ── stub id-build ─────────────────────────────────────────

/// Canonical Piper scales: `[noise, length, noise-w]` =
/// `[0.667, 1.0, 0.8]`. VITS voices exposing the standard
/// three-scale conditioning input read these — a real
/// static-table adapter would let the caller tune per-voice.
pub const DEFAULT_SCALES: [f32; 3] = [0.667, 1.0, 0.8];

/// Byte-cast stub: each UTF-8 byte of the phoneme string
/// becomes an i64 id. Lengths = one entry with the total
/// count (matching VITS's `input_lengths: [1] i64` shape).
/// Scales = the canonical Piper default triple.
pub fn build_stub(phonemes: &str) -> (Vec<i64>, Vec<i64>, Vec<f32>) {
    let input_ids: Vec<i64> = phonemes.bytes().map(|b| b as i64).collect();
    let input_lengths: Vec<i64> = vec![input_ids.len() as i64];
    let scales: Vec<f32> = DEFAULT_SCALES.to_vec();
    (input_ids, input_lengths, scales)
}

// ── payload framing ───────────────────────────────────────

pub fn decode_init_args(bytes: &[u8]) -> Result<String, ActorError> {
    let mut cursor = 0usize;
    let voice_name = read_utf8(bytes, &mut cursor)?;
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "id-build-actor init: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok(voice_name)
}

pub fn encode_init_args(voice_name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + voice_name.len());
    let vb = voice_name.as_bytes();
    out.extend_from_slice(&(vb.len() as u32).to_le_bytes());
    out.extend_from_slice(vb);
    out
}

pub fn decode_build_request(bytes: &[u8]) -> Result<(u32, String), ActorError> {
    let mut cursor = 0usize;
    let sentence_id = read_u32(bytes, &mut cursor)?;
    let phonemes = read_utf8(bytes, &mut cursor)?;
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "build request: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok((sentence_id, phonemes))
}

pub fn encode_build_request(sentence_id: u32, phonemes: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + phonemes.len());
    out.extend_from_slice(&sentence_id.to_le_bytes());
    let pb = phonemes.as_bytes();
    out.extend_from_slice(&(pb.len() as u32).to_le_bytes());
    out.extend_from_slice(pb);
    out
}

pub fn encode_build_reply(
    sentence_id: u32,
    input_ids: &[i64],
    input_lengths: &[i64],
    scales: &[f32],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        4 + 4 + input_ids.len() * 8 + 4 + input_lengths.len() * 8 + 4 + scales.len() * 4,
    );
    out.extend_from_slice(&sentence_id.to_le_bytes());
    write_i64_vec(&mut out, input_ids);
    write_i64_vec(&mut out, input_lengths);
    write_f32_vec(&mut out, scales);
    out
}

pub fn decode_build_reply(
    bytes: &[u8],
) -> Result<(u32, Vec<i64>, Vec<i64>, Vec<f32>), ActorError> {
    let mut cursor = 0usize;
    let sentence_id = read_u32(bytes, &mut cursor)?;
    let input_ids = read_i64_vec(bytes, &mut cursor)?;
    let input_lengths = read_i64_vec(bytes, &mut cursor)?;
    let scales = read_f32_vec(bytes, &mut cursor)?;
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "build reply: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok((sentence_id, input_ids, input_lengths, scales))
}

fn write_i64_vec(out: &mut Vec<u8>, vec: &[i64]) {
    out.extend_from_slice(&(vec.len() as u32).to_le_bytes());
    for v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn write_f32_vec(out: &mut Vec<u8>, vec: &[f32]) {
    out.extend_from_slice(&(vec.len() as u32).to_le_bytes());
    for v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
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

pub fn read_i64_vec(bytes: &[u8], cursor: &mut usize) -> Result<Vec<i64>, ActorError> {
    let n = read_u32(bytes, cursor)? as usize;
    let end = *cursor + n * 8;
    if end > bytes.len() {
        return Err(ActorError::InvalidMessage("i64 vec truncated".into()));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let off = *cursor + i * 8;
        out.push(i64::from_le_bytes(bytes[off..off + 8].try_into().unwrap()));
    }
    *cursor = end;
    Ok(out)
}

pub fn read_f32_vec(bytes: &[u8], cursor: &mut usize) -> Result<Vec<f32>, ActorError> {
    let n = read_u32(bytes, cursor)? as usize;
    let end = *cursor + n * 4;
    if end > bytes.len() {
        return Err(ActorError::InvalidMessage("f32 vec truncated".into()));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let off = *cursor + i * 4;
        out.push(f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()));
    }
    *cursor = end;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_maps_bytes_to_i64_ids() {
        let (ids, lengths, scales) = build_stub("hi");
        assert_eq!(ids, vec![b'h' as i64, b'i' as i64]);
        assert_eq!(lengths, vec![2]);
        assert_eq!(scales, vec![0.667, 1.0, 0.8]);
    }

    #[test]
    fn init_args_round_trip() {
        let bytes = encode_init_args("en_US-lessac-medium");
        assert_eq!(decode_init_args(&bytes).unwrap(), "en_US-lessac-medium");
    }

    #[test]
    fn build_request_round_trip() {
        let bytes = encode_build_request(9, "həˈloʊ");
        let (id, phon) = decode_build_request(&bytes).unwrap();
        assert_eq!(id, 9);
        assert_eq!(phon, "həˈloʊ");
    }

    #[test]
    fn build_reply_round_trip() {
        let bytes = encode_build_reply(3, &[10, 20, 30], &[3], &[0.5, 1.0, 1.5]);
        let (id, ids, lengths, scales) = decode_build_reply(&bytes).unwrap();
        assert_eq!(id, 3);
        assert_eq!(ids, vec![10, 20, 30]);
        assert_eq!(lengths, vec![3]);
        assert_eq!(scales, vec![0.5, 1.0, 1.5]);
    }

    #[test]
    fn build_reply_trailing_bytes_error() {
        let mut bytes = encode_build_reply(1, &[1], &[1], &[0.5]);
        bytes.push(0xAA);
        assert!(matches!(
            decode_build_reply(&bytes),
            Err(ActorError::InvalidMessage(_))
        ));
    }
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
