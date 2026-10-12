//! wasi-nn warmup pool Phase 1 — Warm-Classify guest wasm actor.
//!
//! Owns an `ort::Session` graph handle (via `host:onnx-runtime`)
//! across turns.  Responds to three message types:
//!
//! * `"warm"`     — load the ONNX graph if not already loaded.
//! * `"classify"` — run graph on the framed float tensor,
//!                  reply with the top-K label ids + scores.
//! * `"release"`  — drop the graph.
//!
//! Init args are the raw ONNX model bytes (the driver reads
//! `mobilenetv2.onnx` / `efficientnet_lite4.onnx` and passes
//! verbatim).
//!
//! Wire format (hand-framed little-endian, no serde deps —
//! same style as `warm-session-actor`):
//!
//! ```text
//! classify request payload:
//!   u32       input_len_floats  (must equal 1*C*H*W for the
//!                                 loaded graph — driver pre-
//!                                 decodes + normalises)
//!   f32 * n   input_tensor      (row-major NCHW fp32)
//!   u32       shape_rank
//!   u32 * r   shape_dims        (typically 4: 1, C, H, W)
//!   u32       top_k
//!
//! classify reply payload:
//!   u32       returned_count    (<= top_k, and <=
//!                                 output_len_logits)
//!   for each entry:
//!     u32     label_id
//!     f32     score
//!
//! warm / release: empty payload both ways.
//! ```

#![allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "warm-classify-actor",
        path: "wit",
        generate_all,
    });
}

use std::sync::Mutex;

use bindings::exports::girder::actor::turn::{ActorError, Guest, Message};
use bindings::host::onnx_runtime::runtime::{
    NamedTensor, Session, Tensor, TensorData,
};

struct State {
    model_bytes: Vec<u8>,
    session: Option<Session>,
    input_name: Option<String>,
    output_name: Option<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

struct Component;

impl Guest for Component {
    fn init(args: Vec<u8>) -> Result<(), ActorError> {
        let s = State {
            model_bytes: args,
            session: None,
            input_name: None,
            output_name: None,
        };
        *STATE.lock().unwrap() = Some(s);
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        match msg.message_type.as_str() {
            "warm" => handle_warm(),
            "classify" => handle_classify(&msg.payload),
            "release" => handle_release(),
            other => Err(ActorError::InvalidMessage(format!(
                "warm-classify-actor: unknown message-type {other:?}"
            ))),
        }
    }
}

fn handle_warm() -> Result<Vec<u8>, ActorError> {
    let mut guard = STATE.lock().unwrap();
    let state = guard.as_mut().ok_or_else(|| {
        ActorError::InvalidMessage("state uninitialised — init() never ran".into())
    })?;
    if state.session.is_some() {
        return Ok(Vec::new());
    }
    let session = Session::load(&state.model_bytes).map_err(|e| {
        ActorError::InvalidMessage(format!("session::load: {e:?}"))
    })?;
    // MobileNetV2 exports "data" as input; EfficientNet-Lite4 uses
    // "images:0" or "input:0" depending on export.  Fall back to
    // the first declared input if neither matches.
    let inames = session.input_names();
    state.input_name = inames
        .iter()
        .find(|n| n.as_str() == "data" || n.as_str() == "images:0" || n.as_str() == "input:0")
        .cloned()
        .or_else(|| inames.first().cloned());
    let onames = session.output_names();
    state.output_name = onames.first().cloned();
    state.session = Some(session);
    Ok(Vec::new())
}

fn handle_classify(payload: &[u8]) -> Result<Vec<u8>, ActorError> {
    let mut guard = STATE.lock().unwrap();
    let state = guard.as_mut().ok_or_else(|| {
        ActorError::InvalidMessage("state uninitialised".into())
    })?;
    let session = state.session.as_ref().ok_or_else(|| {
        ActorError::InvalidMessage("classify called before warm".into())
    })?;
    let (input_tensor, shape, top_k) = decode_classify_payload(payload)?;
    let input_name = state.input_name.as_deref().ok_or_else(|| {
        ActorError::InvalidMessage("no input tensor name known".into())
    })?;

    let inputs = vec![NamedTensor {
        name: input_name.to_string(),
        value: Tensor {
            shape,
            data: TensorData::Float32(input_tensor),
        },
    }];

    let outputs = session.run(&inputs).map_err(|e| {
        ActorError::InvalidMessage(format!("session::run: {e:?}"))
    })?;

    let output = outputs
        .iter()
        .find(|nt| Some(&nt.name) == state.output_name.as_ref())
        .or_else(|| outputs.first())
        .ok_or_else(|| ActorError::InvalidMessage("session::run returned no outputs".into()))?;

    let logits = match &output.value.data {
        TensorData::Float32(v) => v.clone(),
        other => {
            return Err(ActorError::InvalidMessage(format!(
                "unexpected output dtype: {other:?}"
            )))
        }
    };

    // Top-K on the fly.  Small K, small vec — no need to sort the
    // whole logits array.  Simple partial-heap replacement.
    let mut top: Vec<(u32, f32)> = Vec::with_capacity(top_k as usize);
    for (i, &score) in logits.iter().enumerate() {
        if top.len() < top_k as usize {
            top.push((i as u32, score));
            if top.len() == top_k as usize {
                // once full, keep sorted so we can find weakest cheaply
                top.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
            }
        } else if score > top.last().unwrap().1 {
            top.pop();
            let ins = top
                .binary_search_by(|probe| {
                    score.partial_cmp(&probe.1).unwrap()
                })
                .unwrap_or_else(|e| e);
            top.insert(ins, (i as u32, score));
        }
    }
    top.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    Ok(encode_classify_reply(&top))
}

fn handle_release() -> Result<Vec<u8>, ActorError> {
    let mut guard = STATE.lock().unwrap();
    if let Some(state) = guard.as_mut() {
        state.session = None;
        state.input_name = None;
        state.output_name = None;
    }
    Ok(Vec::new())
}

fn decode_classify_payload(payload: &[u8]) -> Result<(Vec<f32>, Vec<u32>, u32), ActorError> {
    let mut cur = 0usize;
    let n = read_u32(payload, &mut cur)? as usize;
    let end = cur + n * 4;
    if end > payload.len() {
        return Err(ActorError::InvalidMessage("classify tensor truncated".into()));
    }
    let mut tensor = Vec::with_capacity(n);
    for i in 0..n {
        let off = cur + i * 4;
        tensor.push(f32::from_le_bytes(payload[off..off + 4].try_into().unwrap()));
    }
    cur = end;
    let rank = read_u32(payload, &mut cur)? as usize;
    let mut shape = Vec::with_capacity(rank);
    for _ in 0..rank {
        shape.push(read_u32(payload, &mut cur)?);
    }
    let top_k = read_u32(payload, &mut cur)?;
    if cur != payload.len() {
        return Err(ActorError::InvalidMessage(format!(
            "classify payload has {} trailing bytes",
            payload.len() - cur
        )));
    }
    Ok((tensor, shape, top_k))
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, ActorError> {
    let end = *cursor + 4;
    if end > bytes.len() {
        return Err(ActorError::InvalidMessage("classify payload truncated".into()));
    }
    let v = u32::from_le_bytes(bytes[*cursor..end].try_into().unwrap());
    *cursor = end;
    Ok(v)
}

fn encode_classify_reply(top: &[(u32, f32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + top.len() * 8);
    out.extend_from_slice(&(top.len() as u32).to_le_bytes());
    for (id, score) in top {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&score.to_le_bytes());
    }
    out
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
