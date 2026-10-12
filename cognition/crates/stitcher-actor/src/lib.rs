//! Piper-on-Girder Phase 2 — Stitcher guest wasm actor.
//!
//! Collects PCM chunks from N Warm-Session actors + emits
//! them in sentence-id order to the driver. Chunks that
//! arrive out-of-order buffer internally; the actor drains
//! the buffer whenever the next-expected id arrives (and any
//! consecutive queued ids after it).
//!
//! Turn-actor (§9 nominates loop-actor; turn is functionally
//! equivalent for the message-driven wire — each inbound
//! chunk becomes a `handle()` call that may produce one or
//! many stitched replies, or none).
//!
//! Wire format (hand-framed little-endian):
//!
//! ```text
//! init args:
//!   u32       expected_sentences
//!
//! chunk request payload:
//!   u32       sentence_id
//!   u32       pcm_count
//!   f32 * n   pcm
//!   u32       sample_rate
//!
//! chunk reply payload (variant discriminator = first byte):
//!   0x01 stitched:
//!     u32       chunk_count       (may be > 1 if buffered drain)
//!     For each chunk:
//!       u32     sentence_id
//!       u32     pcm_count
//!       f32 * n pcm
//!       u32     sample_rate
//!   0x02 pending:
//!     (empty — chunk buffered, drain still waiting on
//!     an earlier sentence)
//!   0x03 completed:
//!     (empty — the last chunk drained fully; the driver
//!     stops sending further chunks)
//!
//! abort / release payload: empty. Reply: 0x04 aborted / 0x05 released.
//! ```
//!
//! Reply variant bytes above are 1-indexed so a zero prefix
//! (from an accidental empty payload) doesn't accidentally
//! decode as a valid discriminator.

#![allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "stitcher-actor",
        path: "wit",
        generate_all,
    });
}

use std::collections::BTreeMap;
use std::sync::Mutex;

use bindings::exports::girder::actor::turn::{ActorError, Guest, Message};

/// Reply discriminators — see the module-level wire docs.
pub const REPLY_STITCHED: u8 = 0x01;
pub const REPLY_PENDING: u8 = 0x02;
pub const REPLY_COMPLETED: u8 = 0x03;
pub const REPLY_ABORTED: u8 = 0x04;
pub const REPLY_RELEASED: u8 = 0x05;

/// One buffered chunk waiting for its slot in the drain
/// ordering.
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub sentence_id: u32,
    pub pcm: Vec<f32>,
    pub sample_rate: u32,
}

struct State {
    /// How many sentences the driver said the request has.
    /// The stitcher emits `completed` once it drains the last
    /// one.
    expected_sentences: u32,
    /// The next id the stitcher will drain. Chunks arriving
    /// with `sentence_id > next_expected_id` buffer; chunks
    /// with `sentence_id == next_expected_id` (and any
    /// consecutive ids after) emit immediately.
    next_expected_id: u32,
    /// Out-of-order chunk buffer, keyed by sentence-id.
    /// BTreeMap for cheap ordered iteration during drain.
    pending: BTreeMap<u32, Chunk>,
    /// How many chunks have been emitted so far — used to
    /// detect completion (`emitted == expected_sentences`).
    emitted: u32,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

struct Component;

impl Guest for Component {
    fn init(args: Vec<u8>) -> Result<(), ActorError> {
        let expected = decode_init_args(&args)?;
        *STATE.lock().unwrap() = Some(State {
            expected_sentences: expected,
            next_expected_id: 0,
            pending: BTreeMap::new(),
            emitted: 0,
        });
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        match msg.message_type.as_str() {
            "chunk" => handle_chunk(&msg.payload),
            "abort" => handle_abort(),
            "release" => handle_release(),
            other => Err(ActorError::InvalidMessage(format!(
                "stitcher-actor: unknown message-type {other:?}"
            ))),
        }
    }
}

fn handle_chunk(payload: &[u8]) -> Result<Vec<u8>, ActorError> {
    let mut guard = STATE.lock().unwrap();
    let state = guard.as_mut().ok_or_else(|| {
        ActorError::InvalidMessage("state uninitialised — init() never ran".into())
    })?;

    let chunk = decode_chunk_request(payload)?;
    let ready = accept_chunk(state, chunk);

    if ready.is_empty() {
        // Buffered — not next-expected + no drain triggered.
        return Ok(vec![REPLY_PENDING]);
    }

    // Emit ordered chunks. Bump emitted counter; if we've
    // hit the expected total, the reply is `completed` after
    // the last chunk drain.
    let completed = state.emitted >= state.expected_sentences;
    Ok(encode_stitched_reply(&ready, completed))
}

fn handle_abort() -> Result<Vec<u8>, ActorError> {
    let mut guard = STATE.lock().unwrap();
    if let Some(state) = guard.as_mut() {
        state.pending.clear();
    }
    Ok(vec![REPLY_ABORTED])
}

fn handle_release() -> Result<Vec<u8>, ActorError> {
    *STATE.lock().unwrap() = None;
    Ok(vec![REPLY_RELEASED])
}

/// Ingest a chunk into `state` + return any consecutive
/// chunks that unlock, starting from `next_expected_id`. If
/// the arriving chunk doesn't unlock a drain, returns empty.
/// Bumps `next_expected_id` + `emitted` for every drained
/// chunk.
pub fn accept_chunk(state: &mut State, chunk: Chunk) -> Vec<Chunk> {
    // Duplicates + already-drained ids are silently dropped —
    // ordering is a caller invariant; the stitcher's job is to
    // buffer + reorder, not to catch upstream bugs.
    if chunk.sentence_id < state.next_expected_id {
        return Vec::new();
    }
    state.pending.insert(chunk.sentence_id, chunk);

    let mut ready = Vec::new();
    while let Some(next) = state.pending.remove(&state.next_expected_id) {
        state.next_expected_id += 1;
        state.emitted += 1;
        ready.push(next);
    }
    ready
}

// ── payload framing ───────────────────────────────────────

pub fn decode_init_args(bytes: &[u8]) -> Result<u32, ActorError> {
    if bytes.len() != 4 {
        return Err(ActorError::InvalidMessage(format!(
            "stitcher init: expected 4 bytes, got {}",
            bytes.len()
        )));
    }
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

pub fn encode_init_args(expected: u32) -> Vec<u8> {
    expected.to_le_bytes().to_vec()
}

pub fn decode_chunk_request(bytes: &[u8]) -> Result<Chunk, ActorError> {
    let mut cursor = 0usize;
    let sentence_id = read_u32(bytes, &mut cursor)?;
    let pcm = read_f32_vec(bytes, &mut cursor)?;
    let sample_rate = read_u32(bytes, &mut cursor)?;
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "chunk request: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok(Chunk { sentence_id, pcm, sample_rate })
}

pub fn encode_chunk_request(chunk: &Chunk) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + chunk.pcm.len() * 4);
    out.extend_from_slice(&chunk.sentence_id.to_le_bytes());
    write_f32_vec(&mut out, &chunk.pcm);
    out.extend_from_slice(&chunk.sample_rate.to_le_bytes());
    out
}

/// Encode a `stitched` reply carrying one or more drained
/// chunks, followed by an optional `completed` tail marker
/// when the driver should stop sending.
pub fn encode_stitched_reply(chunks: &[Chunk], completed: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(REPLY_STITCHED);
    out.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
    for c in chunks {
        out.extend_from_slice(&c.sentence_id.to_le_bytes());
        write_f32_vec(&mut out, &c.pcm);
        out.extend_from_slice(&c.sample_rate.to_le_bytes());
    }
    if completed {
        out.push(REPLY_COMPLETED);
    }
    out
}

pub fn decode_stitched_reply(bytes: &[u8]) -> Result<(Vec<Chunk>, bool), ActorError> {
    if bytes.is_empty() {
        return Err(ActorError::InvalidMessage("stitched reply empty".into()));
    }
    if bytes[0] != REPLY_STITCHED {
        return Err(ActorError::InvalidMessage(format!(
            "stitched reply: unexpected discriminator {:#x}",
            bytes[0]
        )));
    }
    let mut cursor = 1usize;
    let n = read_u32(bytes, &mut cursor)? as usize;
    let mut chunks = Vec::with_capacity(n);
    for _ in 0..n {
        let sentence_id = read_u32(bytes, &mut cursor)?;
        let pcm = read_f32_vec(bytes, &mut cursor)?;
        let sample_rate = read_u32(bytes, &mut cursor)?;
        chunks.push(Chunk { sentence_id, pcm, sample_rate });
    }
    let completed = if cursor < bytes.len() {
        if bytes[cursor] != REPLY_COMPLETED {
            return Err(ActorError::InvalidMessage(format!(
                "stitched reply tail: unexpected byte {:#x}",
                bytes[cursor]
            )));
        }
        cursor += 1;
        true
    } else {
        false
    };
    if cursor != bytes.len() {
        return Err(ActorError::InvalidMessage(format!(
            "stitched reply: {} trailing bytes",
            bytes.len() - cursor
        )));
    }
    Ok((chunks, completed))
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

    fn empty_state(expected: u32) -> State {
        State {
            expected_sentences: expected,
            next_expected_id: 0,
            pending: BTreeMap::new(),
            emitted: 0,
        }
    }

    #[test]
    fn accept_in_order_drains_immediately() {
        let mut s = empty_state(3);
        let c0 = Chunk { sentence_id: 0, pcm: vec![0.1], sample_rate: 22050 };
        let drained = accept_chunk(&mut s, c0.clone());
        assert_eq!(drained, vec![c0]);
        assert_eq!(s.next_expected_id, 1);
        assert_eq!(s.emitted, 1);
        assert!(s.pending.is_empty());
    }

    #[test]
    fn accept_out_of_order_buffers_until_next_expected_arrives() {
        let mut s = empty_state(3);
        let c1 = Chunk { sentence_id: 1, pcm: vec![0.1], sample_rate: 22050 };
        let drained = accept_chunk(&mut s, c1.clone());
        assert!(drained.is_empty());
        assert_eq!(s.pending.len(), 1);
        assert_eq!(s.next_expected_id, 0);

        // Now 0 arrives — should drain 0 AND 1.
        let c0 = Chunk { sentence_id: 0, pcm: vec![0.5], sample_rate: 22050 };
        let drained = accept_chunk(&mut s, c0.clone());
        assert_eq!(drained, vec![c0, c1]);
        assert_eq!(s.next_expected_id, 2);
        assert_eq!(s.emitted, 2);
        assert!(s.pending.is_empty());
    }

    #[test]
    fn accept_ignores_duplicates_and_stale_ids() {
        let mut s = empty_state(2);
        let c0 = Chunk { sentence_id: 0, pcm: vec![0.5], sample_rate: 22050 };
        accept_chunk(&mut s, c0.clone());
        // Same id again — stale.
        let stale = Chunk { sentence_id: 0, pcm: vec![9.9], sample_rate: 22050 };
        let drained = accept_chunk(&mut s, stale);
        assert!(drained.is_empty());
    }

    #[test]
    fn accept_completion_signal_after_last_expected() {
        let mut s = empty_state(2);
        accept_chunk(&mut s, Chunk { sentence_id: 0, pcm: vec![1.0], sample_rate: 22050 });
        accept_chunk(&mut s, Chunk { sentence_id: 1, pcm: vec![2.0], sample_rate: 22050 });
        assert_eq!(s.emitted, s.expected_sentences);
    }

    #[test]
    fn init_args_round_trip() {
        assert_eq!(decode_init_args(&encode_init_args(42)).unwrap(), 42);
    }

    #[test]
    fn init_args_wrong_length_errors() {
        assert!(matches!(
            decode_init_args(&[0u8; 3]),
            Err(ActorError::InvalidMessage(_))
        ));
    }

    #[test]
    fn chunk_request_round_trip() {
        let c = Chunk {
            sentence_id: 7,
            pcm: vec![0.1, 0.2, 0.3],
            sample_rate: 16000,
        };
        let bytes = encode_chunk_request(&c);
        let decoded = decode_chunk_request(&bytes).unwrap();
        assert_eq!(decoded, c);
    }

    #[test]
    fn stitched_reply_round_trip_single_chunk_no_completion() {
        let c = Chunk {
            sentence_id: 1,
            pcm: vec![0.5, -0.5],
            sample_rate: 22050,
        };
        let bytes = encode_stitched_reply(&[c.clone()], false);
        let (chunks, completed) = decode_stitched_reply(&bytes).unwrap();
        assert_eq!(chunks, vec![c]);
        assert!(!completed);
    }

    #[test]
    fn stitched_reply_round_trip_multi_chunk_with_completion() {
        let chunks = vec![
            Chunk { sentence_id: 0, pcm: vec![1.0], sample_rate: 22050 },
            Chunk { sentence_id: 1, pcm: vec![2.0], sample_rate: 22050 },
        ];
        let bytes = encode_stitched_reply(&chunks, true);
        let (out, completed) = decode_stitched_reply(&bytes).unwrap();
        assert_eq!(out, chunks);
        assert!(completed);
    }

    #[test]
    fn stitched_reply_bad_discriminator_errors() {
        assert!(matches!(
            decode_stitched_reply(&[0xFF, 0, 0, 0, 0]),
            Err(ActorError::InvalidMessage(_))
        ));
    }
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
