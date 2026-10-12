//! Piper-on-Girder Phase 1 — Warm-Session guest wasm actor.
//!
//! Owns an `ort::Session` handle (via `host:onnx-runtime`) across
//! turns.  Responds to three message types over its mailbox:
//!
//! * `"warm"` — load the ONNX graph if not already loaded.
//! * `"synthesize"` — run the graph on the framed inputs, reply
//!   with raw f32 PCM.
//! * `"release"` — drop the graph.
//!
//! Init args are the raw ONNX model bytes (the driver reads
//! `model.onnx` and passes it verbatim).
//!
//! Wire format (hand-framed little-endian, no serde deps):
//!
//! ```text
//! synthesize request payload:
//!   u32       input_ids_count
//!   i64 * n   input_ids
//!   u32       input_lengths_count
//!   i64 * n   input_lengths
//!   u32       scales_count
//!   f32 * n   scales           (usually 3 values: noise, length, noise-w)
//!
//! synthesize reply payload:
//!   u32       pcm_len          (count of f32 samples)
//!   f32 * n   pcm              (little-endian)
//!
//! warm / release: empty payload both ways.
//! ```
//!
//! See `docs/spec/piper-on-girder.md` for the full pilot design.

#![allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "warm-session-actor",
        path: "wit",
        generate_all,
    });
}

use std::sync::Mutex;

use bindings::exports::girder::actor::turn::{ActorError, Guest, Message};
use bindings::host::onnx_runtime::runtime::{
    NamedTensor, Session, Tensor, TensorData,
};

// ── module-scope state ─────────────────────────────────────────────────
//
// Turn-actor lifecycle: init(args) runs once; handle(msg) runs many
// times.  wit-bindgen's Guest trait is stateless — actor state has
// to live at module scope.  Mutex to satisfy Sync bound; contention
// is impossible under Girder's turn-actor model (one handle at a
// time per incarnation).

struct State {
    model_bytes: Vec<u8>,
    session: Option<Session>,
    input_id_name: Option<String>,
    input_lengths_name: Option<String>,
    scales_name: Option<String>,
    output_name: Option<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

struct Component;

impl Guest for Component {
    fn init(args: Vec<u8>) -> Result<(), ActorError> {
        let s = State {
            model_bytes: args,
            session: None,
            input_id_name: None,
            input_lengths_name: None,
            scales_name: None,
            output_name: None,
        };
        *STATE.lock().unwrap() = Some(s);
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        match msg.message_type.as_str() {
            "warm" => handle_warm(),
            "synthesize" => handle_synthesize(&msg.payload),
            "release" => handle_release(),
            other => Err(ActorError::InvalidMessage(format!(
                "warm-session-actor: unknown message-type {other:?}"
            ))),
        }
    }
}

// ── handlers ───────────────────────────────────────────────────────────

fn handle_warm() -> Result<Vec<u8>, ActorError> {
    let mut guard = STATE.lock().unwrap();
    let state = guard.as_mut().ok_or_else(|| {
        ActorError::InvalidMessage("state uninitialised — init() never ran".into())
    })?;

    if state.session.is_some() {
        return Ok(Vec::new());
    }

    // Load — blocking; ~800 ms on macOS ARM per the #794 bench.  This
    // is exactly the cost the pilot is trying to amortise.
    let session = Session::load(&state.model_bytes).map_err(|e| {
        ActorError::InvalidMessage(format!("session::load: {e:?}"))
    })?;

    // Cache input/output names so `handle_synthesize` doesn't re-query
    // the graph metadata on every call.  VITS voices have four
    // named inputs (input, input_lengths, scales, sid) and one
    // output (output).  We only wire the first three inputs; sid is
    // optional and voices without speaker-id conditioning don't
    // declare it.
    let names = session.input_names();
    state.input_id_name = names.iter().find(|n| *n == "input").cloned();
    state.input_lengths_name = names
        .iter()
        .find(|n| *n == "input_lengths")
        .cloned();
    state.scales_name = names.iter().find(|n| *n == "scales").cloned();
    let out_names = session.output_names();
    state.output_name = out_names.first().cloned();

    state.session = Some(session);
    Ok(Vec::new())
}

fn handle_synthesize(payload: &[u8]) -> Result<Vec<u8>, ActorError> {
    let mut guard = STATE.lock().unwrap();
    let state = guard.as_mut().ok_or_else(|| {
        ActorError::InvalidMessage("state uninitialised".into())
    })?;
    let session = state.session.as_ref().ok_or_else(|| {
        ActorError::InvalidMessage("synthesize called before warm".into())
    })?;

    let (input_ids, input_lengths, scales) = decode_synthesize_payload(payload)?;
    let input_id_name = state.input_id_name.as_deref().ok_or_else(|| {
        ActorError::InvalidMessage("input tensor 'input' missing from graph".into())
    })?;
    let input_lengths_name = state.input_lengths_name.as_deref().ok_or_else(|| {
        ActorError::InvalidMessage("input tensor 'input_lengths' missing".into())
    })?;
    let scales_name = state.scales_name.as_deref().ok_or_else(|| {
        ActorError::InvalidMessage("input tensor 'scales' missing".into())
    })?;

    let input_ids_shape = vec![1u32, input_ids.len() as u32];
    let input_lengths_shape = vec![1u32];
    let scales_shape = vec![scales.len() as u32];

    let inputs = vec![
        NamedTensor {
            name: input_id_name.to_string(),
            value: Tensor {
                shape: input_ids_shape,
                data: TensorData::Int64(input_ids),
            },
        },
        NamedTensor {
            name: input_lengths_name.to_string(),
            value: Tensor {
                shape: input_lengths_shape,
                data: TensorData::Int64(input_lengths),
            },
        },
        NamedTensor {
            name: scales_name.to_string(),
            value: Tensor {
                shape: scales_shape,
                data: TensorData::Float32(scales),
            },
        },
    ];

    let outputs = session.run(&inputs).map_err(|e| {
        ActorError::InvalidMessage(format!("session::run: {e:?}"))
    })?;

    // Pick the first output tensor.  VITS emits a single audio
    // tensor; if the graph names it "output" we prefer that,
    // otherwise fall back to the first.
    let output = outputs
        .iter()
        .find(|nt| Some(&nt.name) == state.output_name.as_ref())
        .or_else(|| outputs.first())
        .ok_or_else(|| ActorError::InvalidMessage("session::run returned no outputs".into()))?;

    let pcm = match &output.value.data {
        TensorData::Float32(v) => v.clone(),
        other => {
            return Err(ActorError::InvalidMessage(format!(
                "unexpected output dtype: {other:?}"
            )))
        }
    };

    Ok(encode_pcm_reply(&pcm))
}

fn handle_release() -> Result<Vec<u8>, ActorError> {
    let mut guard = STATE.lock().unwrap();
    if let Some(state) = guard.as_mut() {
        state.session = None;
        state.input_id_name = None;
        state.input_lengths_name = None;
        state.scales_name = None;
        state.output_name = None;
    }
    Ok(Vec::new())
}

// ── payload framing ────────────────────────────────────────────────────

fn decode_synthesize_payload(
    payload: &[u8],
) -> Result<(Vec<i64>, Vec<i64>, Vec<f32>), ActorError> {
    let mut cursor = 0usize;
    let input_ids = read_i64_vec(payload, &mut cursor)?;
    let input_lengths = read_i64_vec(payload, &mut cursor)?;
    let scales = read_f32_vec(payload, &mut cursor)?;
    if cursor != payload.len() {
        return Err(ActorError::InvalidMessage(format!(
            "synthesize payload has {} trailing bytes",
            payload.len() - cursor
        )));
    }
    Ok((input_ids, input_lengths, scales))
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, ActorError> {
    let end = *cursor + 4;
    if end > bytes.len() {
        return Err(ActorError::InvalidMessage("synthesize payload truncated".into()));
    }
    let v = u32::from_le_bytes(bytes[*cursor..end].try_into().unwrap());
    *cursor = end;
    Ok(v)
}

fn read_i64_vec(bytes: &[u8], cursor: &mut usize) -> Result<Vec<i64>, ActorError> {
    let n = read_u32(bytes, cursor)? as usize;
    let end = *cursor + n * 8;
    if end > bytes.len() {
        return Err(ActorError::InvalidMessage("synthesize i64 vec truncated".into()));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let off = *cursor + i * 8;
        out.push(i64::from_le_bytes(bytes[off..off + 8].try_into().unwrap()));
    }
    *cursor = end;
    Ok(out)
}

fn read_f32_vec(bytes: &[u8], cursor: &mut usize) -> Result<Vec<f32>, ActorError> {
    let n = read_u32(bytes, cursor)? as usize;
    let end = *cursor + n * 4;
    if end > bytes.len() {
        return Err(ActorError::InvalidMessage("synthesize f32 vec truncated".into()));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let off = *cursor + i * 4;
        out.push(f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()));
    }
    *cursor = end;
    Ok(out)
}

fn encode_pcm_reply(pcm: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + pcm.len() * 4);
    out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    for s in pcm {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
