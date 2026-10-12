//! wasi-nn warmup pool Phase 2 slice 1 — LiteRT lane Warm-Classify
//! guest wasm actor.  Sibling to warm-classify-actor (ORT).  Owns
//! a `LitertSession` handle across turns; same wire format.

#![allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "warm-classify-litert-actor",
        path: "wit",
        generate_all,
    });
}

use std::sync::Mutex;

use bindings::exports::girder::actor::turn::{ActorError, Guest, Message};
use bindings::host::litert_runtime::runtime::{
    NamedTensor, Session, Tensor, TensorData,
};

struct State {
    model_bytes: Vec<u8>,
    session: Option<Session>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

struct Component;

impl Guest for Component {
    fn init(args: Vec<u8>) -> Result<(), ActorError> {
        *STATE.lock().unwrap() = Some(State {
            model_bytes: args,
            session: None,
        });
        Ok(())
    }

    fn handle(msg: Message) -> Result<Vec<u8>, ActorError> {
        match msg.message_type.as_str() {
            "warm" => handle_warm(),
            "classify" => handle_classify(&msg.payload),
            "release" => handle_release(),
            other => Err(ActorError::InvalidMessage(format!(
                "warm-classify-litert-actor: unknown message-type {other:?}"
            ))),
        }
    }
}

fn handle_warm() -> Result<Vec<u8>, ActorError> {
    let mut guard = STATE.lock().unwrap();
    let state = guard.as_mut().ok_or_else(|| {
        ActorError::InvalidMessage("state uninitialised".into())
    })?;
    if state.session.is_some() {
        return Ok(Vec::new());
    }
    // LiteRT default delegate = None (interpreter-only CPU).  A
    // driver-side env var can flip this to xnnpack via a future
    // extension; the pilot's satisfier already accepts the delegate
    // arg but we don't wire the driver-side switch here.
    let session = Session::load(&state.model_bytes, None).map_err(|e| {
        ActorError::InvalidMessage(format!("session::load: {e:?}"))
    })?;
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

    let inputs = vec![NamedTensor {
        name: "input".to_string(),
        value: Tensor {
            shape,
            data: TensorData::Float32(input_tensor),
        },
    }];

    // Empty signature = LiteRT default signature (satisfier's pilot
    // scope only supports this one; multi-signature returns
    // invalid-input at the satisfier boundary).
    let outputs = session.run(&String::new(), &inputs).map_err(|e| {
        ActorError::InvalidMessage(format!("session::run: {e:?}"))
    })?;
    let output = outputs.first().ok_or_else(|| {
        ActorError::InvalidMessage("session::run returned no outputs".into())
    })?;

    let logits = match &output.value.data {
        TensorData::Float32(v) => v.clone(),
        other => {
            return Err(ActorError::InvalidMessage(format!(
                "unexpected output dtype: {other:?}"
            )))
        }
    };

    // Top-K on the fly (same shape as warm-classify-actor).
    let mut top: Vec<(u32, f32)> = Vec::with_capacity(top_k as usize);
    for (i, &score) in logits.iter().enumerate() {
        if top.len() < top_k as usize {
            top.push((i as u32, score));
            if top.len() == top_k as usize {
                top.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
            }
        } else if score > top.last().unwrap().1 {
            top.pop();
            let ins = top
                .binary_search_by(|probe| score.partial_cmp(&probe.1).unwrap())
                .unwrap_or_else(|e| e);
            top.insert(ins, (i as u32, score));
        }
    }
    top.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    Ok(encode_classify_reply(&top))
}

fn handle_release() -> Result<Vec<u8>, ActorError> {
    if let Some(state) = STATE.lock().unwrap().as_mut() {
        state.session = None;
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
