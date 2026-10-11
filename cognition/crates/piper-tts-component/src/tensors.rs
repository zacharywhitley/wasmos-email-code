//! Piper VITS tensor construction + output unpacking.
//!
//! Piper's VITS ONNX graph named `main` consumes three
//! inputs and produces a single audio tensor:
//!
//! ```text
//! input         [1, N]  int64   — phoneme IDs (from phonemes::phonemes_to_ids)
//! input_lengths [1]     int64   — sequence length (== N)
//! scales        [3]     float32 — [noise_scale, length_scale, noise_w]
//! ─────────────────────────────
//! output        [1, S]  float32 — mono PCM at voice.audio.sample_rate
//! ```
//!
//! Piper's Python reference names the audio output `"output"`;
//! some re-exports (piper-tts, notably) rename it. The
//! unpack helper looks up `"output"` first and falls back to
//! the sole tensor when the graph has just one — matches
//! `crates/cognition-piper::synthesize_from_phoneme_ids`
//! lines 336-347.
//!
//! Pure functions over the wit-bindgen-generated
//! `NamedTensor` / `TensorData` types — no wasm-only calls,
//! so the whole module is compiled and unit-tested natively
//! against a re-declared stunt-double of the binding types
//! (see `TensorLike` below).

use crate::bindings::tegmentum::ai::inference as inf;

/// Build the three-input list for `invoke(model, "main", …)`.
///
/// Ownership: `ids` is copied into an `Int64` tensor; scales
/// are copied into a `Float32` tensor. Both copies are one
/// linear pass — Piper's phoneme sequences are small (a few
/// dozen IDs per sentence chunk), so alloc cost is a rounding
/// error compared to the VITS forward pass.
pub fn build_vits_inputs(ids: &[i64], scales: [f32; 3]) -> Vec<inf::NamedTensor> {
    let seq_len = ids.len() as u32;
    vec![
        inf::NamedTensor {
            name: "input".into(),
            value: inf::Tensor {
                shape: vec![1, seq_len],
                data: inf::TensorData::Int64(ids.to_vec()),
            },
        },
        inf::NamedTensor {
            name: "input_lengths".into(),
            value: inf::Tensor {
                shape: vec![1],
                data: inf::TensorData::Int64(vec![ids.len() as i64]),
            },
        },
        inf::NamedTensor {
            name: "scales".into(),
            value: inf::Tensor {
                shape: vec![3],
                data: inf::TensorData::Float32(scales.to_vec()),
            },
        },
    ]
}

/// Piper output-tensor lookup errors — narrow so the
/// caller can map to a specific `speech::speech-error`
/// variant.
#[derive(Debug, Clone)]
pub enum OutputUnpackError {
    /// The graph returned zero outputs.
    NoOutputs,
    /// The single output (or the one named "output") had a
    /// non-Float32 payload — Piper VITS always emits float32
    /// audio, so this indicates the wrong graph name or a
    /// non-Piper model.
    UnexpectedDtype,
}

impl std::fmt::Display for OutputUnpackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OutputUnpackError::NoOutputs => write!(f, "piper VITS main: no outputs"),
            OutputUnpackError::UnexpectedDtype => {
                write!(f, "piper VITS main: expected float32 audio output")
            }
        }
    }
}

/// Extract the audio-sample `Vec<f32>` from the graph's
/// output list. Prefers a tensor named `"output"`; falls back
/// to the sole/first tensor when the graph doesn't use that
/// name. Verbatim port of
/// `cognition-piper::synthesize_from_phoneme_ids` lines
/// 336-349.
pub fn unpack_audio_output(
    mut outputs: Vec<inf::NamedTensor>,
) -> Result<Vec<f32>, OutputUnpackError> {
    if outputs.is_empty() {
        return Err(OutputUnpackError::NoOutputs);
    }
    // Prefer "output" by name; otherwise take the sole/first
    // tensor. This mirrors Piper reference behavior.
    let idx = outputs
        .iter()
        .position(|t| t.name == "output")
        .unwrap_or(0);
    let picked = outputs.swap_remove(idx);
    match picked.value.data {
        inf::TensorData::Float32(v) => Ok(v),
        _ => Err(OutputUnpackError::UnexpectedDtype),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_vits_inputs_shapes_and_dtypes() {
        let ids = vec![1_i64, 0, 10, 0, 11, 0, 2];
        let scales = [0.667_f32, 1.0, 0.8];
        let inputs = build_vits_inputs(&ids, scales);
        assert_eq!(inputs.len(), 3);

        // "input": [1, 7] int64 with the ids verbatim.
        let input = inputs.iter().find(|t| t.name == "input").unwrap();
        assert_eq!(input.value.shape, vec![1, 7]);
        match &input.value.data {
            inf::TensorData::Int64(v) => assert_eq!(v, &ids),
            other => panic!("expected Int64, got {other:?}"),
        }

        // "input_lengths": [1] int64 with the length.
        let lens = inputs.iter().find(|t| t.name == "input_lengths").unwrap();
        assert_eq!(lens.value.shape, vec![1]);
        match &lens.value.data {
            inf::TensorData::Int64(v) => assert_eq!(v, &vec![7_i64]),
            other => panic!("expected Int64, got {other:?}"),
        }

        // "scales": [3] float32 with the scale tuple.
        let sc = inputs.iter().find(|t| t.name == "scales").unwrap();
        assert_eq!(sc.value.shape, vec![3]);
        match &sc.value.data {
            inf::TensorData::Float32(v) => assert_eq!(v, &scales.to_vec()),
            other => panic!("expected Float32, got {other:?}"),
        }
    }

    #[test]
    fn build_vits_inputs_empty_ids_still_wellformed() {
        // Degenerate but not the caller's job to reject here
        // — Guest::synthesize catches empty text upstream.
        // Just make sure we produce a shape [1, 0] tensor
        // instead of crashing.
        let inputs = build_vits_inputs(&[], [0.667, 1.0, 0.8]);
        let input = inputs.iter().find(|t| t.name == "input").unwrap();
        assert_eq!(input.value.shape, vec![1, 0]);
        let lens = inputs.iter().find(|t| t.name == "input_lengths").unwrap();
        match &lens.value.data {
            inf::TensorData::Int64(v) => assert_eq!(v, &vec![0_i64]),
            other => panic!("expected Int64, got {other:?}"),
        }
    }

    fn f32_tensor(name: &str, samples: Vec<f32>) -> inf::NamedTensor {
        inf::NamedTensor {
            name: name.into(),
            value: inf::Tensor {
                shape: vec![1, samples.len() as u32],
                data: inf::TensorData::Float32(samples),
            },
        }
    }

    #[test]
    fn unpack_prefers_named_output() {
        // Two tensors, the audio one named "output": should
        // be picked regardless of order.
        let outs = vec![
            f32_tensor("aux", vec![0.0, 0.0]),
            f32_tensor("output", vec![0.1, 0.2, 0.3]),
        ];
        let v = unpack_audio_output(outs).unwrap();
        assert_eq!(v, vec![0.1, 0.2, 0.3]);
    }

    #[test]
    fn unpack_falls_back_to_sole_tensor() {
        // Single unnamed-audio tensor — take it.
        let outs = vec![f32_tensor("audio", vec![0.5])];
        let v = unpack_audio_output(outs).unwrap();
        assert_eq!(v, vec![0.5]);
    }

    #[test]
    fn unpack_empty_outputs_errors_clean() {
        let e = unpack_audio_output(vec![]).unwrap_err();
        assert!(matches!(e, OutputUnpackError::NoOutputs));
    }

    #[test]
    fn unpack_wrong_dtype_errors_clean() {
        // Piper always emits float32; a non-Piper model
        // returning int32 should surface UnexpectedDtype.
        let outs = vec![inf::NamedTensor {
            name: "output".into(),
            value: inf::Tensor {
                shape: vec![1, 3],
                data: inf::TensorData::Int32(vec![1, 2, 3]),
            },
        }];
        let e = unpack_audio_output(outs).unwrap_err();
        assert!(matches!(e, OutputUnpackError::UnexpectedDtype));
    }
}
