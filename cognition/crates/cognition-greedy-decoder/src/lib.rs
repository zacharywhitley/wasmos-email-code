//! Iterative greedy autoregressive-decoder loop shared across
//! Vision/Speech-Encoder-Decoder (VED / SED) guest components.
//!
//! Every mainstream encoder-decoder ONNX export in the workspace
//! (whisper-transcribe, trocr-recognize, and the follow-on Donut /
//! Nougat guests) presents the same signature on its decoder:
//! `input_ids: [1, seq_len]` + `encoder_hidden_states: [1, N, D]`
//! → `logits: [1, seq_len, vocab_size]`.  The greedy loop over
//! that shape is identical across guests, so it lives here.
//!
//! # Consumer wiring
//!
//! The ONNX invoke step is passed in as a [`DecoderStep`] callback
//! so this crate has no dependency on any WIT surface and its
//! argmax + EOS/max-len/cancel termination logic is testable
//! natively without a wasm runtime or an inference provider.  A
//! consumer's callback typically:
//!
//!   1. Reshapes `input_ids` + the (already-computed once)
//!      encoder hidden state into an
//!      `inference::NamedTensor` list.
//!   2. Calls `inf::invoke(&decoder_model, "main", &inputs)`.
//!   3. Locates the `"logits"` output tensor.
//!   4. Returns the flat logits slice + vocab size.
//!
//! # History
//!
//! Extracted from `whisper-transcribe-component::decoder` (task
//! #786 slice 3a) after `trocr-recognize-component` needed the
//! same shape at slice 2 of the Recognize live-runtime arc.  The
//! module was byte-identical between the two guests before this
//! extraction; both now `pub use` this crate under a `decoder`
//! alias so existing `crate::decoder::*` paths keep working.

extern crate alloc;

use alloc::vec::Vec;

/// Outcome of one decoder step.
pub struct DecoderStepOutput {
    /// Flat logits for the whole sequence: length
    /// `seq_len * vocab_size` in row-major order.
    pub logits: Vec<f32>,
    /// The last dimension of the logits tensor.  Cached
    /// alongside the flat vec so the caller doesn't have to
    /// re-derive it from the returned tensor's shape.
    pub vocab_size: usize,
}

/// Callback the loop invokes once per generated token.
/// `input_ids` is the current context; the callback runs the
/// decoder ONNX with it + the (already-computed once) encoder
/// hidden state.
pub trait DecoderStep {
    fn step(&mut self, input_ids: &[i64]) -> Result<DecoderStepOutput, DecodeError>;
}

/// A closure impl so callers can pass `|ids| { ... }` without
/// declaring a struct.  Mirrors `FnMut(&[i64]) -> Result<...>`.
impl<F> DecoderStep for F
where
    F: FnMut(&[i64]) -> Result<DecoderStepOutput, DecodeError>,
{
    fn step(&mut self, input_ids: &[i64]) -> Result<DecoderStepOutput, DecodeError> {
        (self)(input_ids)
    }
}

/// Everything that can go wrong during a greedy decode that
/// isn't a wasm-side / inference-side failure.  Callback errors
/// propagate as-is via [`Self::Callback`].
#[derive(Debug)]
pub enum DecodeError {
    /// The callback returned `Err`.  Payload is the callback's
    /// message.
    Callback(String),
    /// A returned logits tensor was empty or too short to slice
    /// the last position.
    EmptyLogits,
    /// A returned logits tensor's length didn't divide evenly
    /// by `vocab_size`.
    ShapeMismatch { got: usize, vocab_size: usize },
}

impl core::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DecodeError::Callback(m) => write!(f, "decoder callback failed: {m}"),
            DecodeError::EmptyLogits => write!(f, "decoder returned empty logits"),
            DecodeError::ShapeMismatch { got, vocab_size } => write!(
                f,
                "logits length {got} not divisible by vocab_size {vocab_size}"
            ),
        }
    }
}

/// Cooperative cancel callback.  Polled between decoder
/// iterations so a caller can abort a long transcript
/// mid-decode without waiting for `<|endoftext|>`.  The default
/// `|| false` implementation is non-cancellable.
pub trait CancelProbe {
    fn is_cancelled(&self) -> bool;
}

impl<F> CancelProbe for F
where
    F: Fn() -> bool,
{
    fn is_cancelled(&self) -> bool {
        (self)()
    }
}

/// Sentinel "never cancels" probe.  Passed by callers that
/// don't wire a real cancel signal (e.g. the unit tests below).
pub struct NoCancel;
impl CancelProbe for NoCancel {
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Test-support helpers reusable across every consumer's numerics-
/// validation harness.  Kept top-level (not behind a feature flag)
/// because the whole crate is tiny + no_std-friendly; unused
/// symbols are dead-stripped at link time so consumers who don't
/// use them pay nothing.
pub mod test_support {
    extern crate alloc;
    use alloc::format;
    use alloc::vec;
    use alloc::vec::Vec;

    use super::{DecodeError, DecoderStep, DecoderStepOutput};

    /// Mock `DecoderStep` that plays a pre-recorded per-step last-
    /// position logits stream — the shape `scripts/compute_reference.py`
    /// emits into `decoder_logits.json` on both the trocr and whisper
    /// numerics harnesses.  Because [`greedy_decode`](super::greedy_decode)
    /// only reads the last position of the returned logits tensor,
    /// we synthesize `[1, seq_len, vocab_size]` with zeros for the
    /// earlier positions and the recorded slice at the tail — same
    /// shape a real ONNX decoder would return.
    ///
    /// Returns [`DecodeError::Callback`] with a descriptive message
    /// when the recorded stream runs short or when a step's recorded
    /// slice length disagrees with the declared vocab size — surfaces
    /// as a fixture-format bug rather than a mysterious argmax.
    pub struct RecordedDecoderStep {
        vocab: usize,
        per_step_last: Vec<Vec<f32>>,
        cursor: usize,
    }

    impl RecordedDecoderStep {
        /// Build a replay from a `(vocab_size, per-step last-position logits)`
        /// pair.  Neither is validated up-front — mismatches surface
        /// as `DecodeError::Callback` at the offending `step()` call.
        pub fn new(vocab: usize, per_step_last: Vec<Vec<f32>>) -> Self {
            Self {
                vocab,
                per_step_last,
                cursor: 0,
            }
        }
    }

    impl DecoderStep for RecordedDecoderStep {
        fn step(&mut self, input_ids: &[i64]) -> Result<DecoderStepOutput, DecodeError> {
            if self.cursor >= self.per_step_last.len() {
                return Err(DecodeError::Callback(format!(
                    "recorded decoder ran out of steps at cursor {}",
                    self.cursor
                )));
            }
            let last = &self.per_step_last[self.cursor];
            if last.len() != self.vocab {
                return Err(DecodeError::Callback(format!(
                    "step {} recorded logits length {} != vocab_size {}",
                    self.cursor,
                    last.len(),
                    self.vocab,
                )));
            }
            let seq_len = input_ids.len();
            let mut logits = vec![0.0f32; seq_len * self.vocab];
            let base = (seq_len - 1) * self.vocab;
            logits[base..base + self.vocab].copy_from_slice(last);
            self.cursor += 1;
            Ok(DecoderStepOutput {
                logits,
                vocab_size: self.vocab,
            })
        }
    }
}

/// Iterative greedy decode without KV cache.  Verbatim port of
/// `cognition-whisper-ort::WhisperOrtRecognizer::greedy_decode`
/// with the ONNX invoke abstracted behind [`DecoderStep`].
///
/// Runs the decoder callback once per generated token, feeding
/// the growing `input_ids` on each iteration.  O(n²) in
/// sequence length; KV-cache reuse via
/// `decoder_model_merged.onnx` is a follow-on that changes the
/// input shape from `[1, seq_len]` to `[1, 1]` after the first
/// step.
///
/// Termination:
///   - `<|endoftext|>` (== `eos_token_id`) generated → break
///     (eos IS included in the returned tokens for compatibility
///     with cognition-whisper-ort's behavior; the caller trims
///     it during detokenize)
///   - `tokens.len() == max_len` → break
///   - `cancel.is_cancelled()` true between iterations → break
///     with tokens accumulated so far (partial output preserved)
pub fn greedy_decode<S: DecoderStep, C: CancelProbe>(
    prefix: &[i64],
    eos_token_id: i64,
    max_len: usize,
    mut step: S,
    cancel: &C,
) -> Result<Vec<i64>, DecodeError> {
    let mut tokens: Vec<i64> = prefix.to_vec();

    while tokens.len() < max_len {
        if cancel.is_cancelled() {
            break;
        }
        let seq_len = tokens.len();

        let out = step.step(&tokens)?;
        let expected_len = seq_len * out.vocab_size;
        if out.logits.len() != expected_len {
            return Err(DecodeError::ShapeMismatch {
                got: out.logits.len(),
                vocab_size: out.vocab_size,
            });
        }
        if out.vocab_size == 0 {
            return Err(DecodeError::EmptyLogits);
        }

        // Argmax over the LAST position's logits.
        let last_slice_start = (seq_len - 1) * out.vocab_size;
        let last_slice_end = last_slice_start + out.vocab_size;
        let last_logits = &out.logits[last_slice_start..last_slice_end];
        let next_idx = argmax(last_logits)?;
        let next = next_idx as i64;
        tokens.push(next);
        if next == eos_token_id {
            break;
        }
    }
    Ok(tokens)
}

/// Argmax over a slice of f32.  Panic-free (returns an error
/// on empty input) + NaN-tolerant (NaNs compare as `Equal`,
/// so a trailing NaN doesn't shadow the true max).
fn argmax(xs: &[f32]) -> Result<usize, DecodeError> {
    let mut best_idx = 0usize;
    let mut best_val = f32::NEG_INFINITY;
    let mut saw_any = false;
    for (i, &v) in xs.iter().enumerate() {
        // NaN → skip; matches the `Equal` fallback in the
        // native code.
        if v.is_nan() {
            continue;
        }
        if !saw_any || v > best_val {
            best_idx = i;
            best_val = v;
            saw_any = true;
        }
    }
    if !saw_any {
        return Err(DecodeError::EmptyLogits);
    }
    Ok(best_idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Convenience: build a DecoderStep that returns fixed logits
    /// for every call and tracks call count.  Used to unit-test
    /// termination + argmax behavior without any real ONNX.
    struct ConstStep {
        logits_per_position: Vec<f32>,
        vocab_size: usize,
        calls: usize,
    }
    impl DecoderStep for ConstStep {
        fn step(&mut self, input_ids: &[i64]) -> Result<DecoderStepOutput, DecodeError> {
            self.calls += 1;
            let seq_len = input_ids.len();
            let mut logits = Vec::with_capacity(seq_len * self.vocab_size);
            for _ in 0..seq_len {
                logits.extend_from_slice(&self.logits_per_position);
            }
            Ok(DecoderStepOutput {
                logits,
                vocab_size: self.vocab_size,
            })
        }
    }

    #[test]
    fn greedy_picks_max_index_each_step() {
        // vocab=5, index 3 has the max logit.  Every step picks 3.
        let step = ConstStep {
            logits_per_position: vec![0.1, 0.2, 0.3, 0.9, 0.4],
            vocab_size: 5,
            calls: 0,
        };
        let out = greedy_decode(&[1, 2], 3, /*max_len*/ 5, step, &NoCancel).unwrap();
        // Prefix [1, 2] → append 3 → 3 is eos → break.
        assert_eq!(out, vec![1, 2, 3]);
    }

    #[test]
    fn greedy_respects_max_len_when_no_eos() {
        // eos=99 never hit; loop stops at max_len.
        let step = ConstStep {
            logits_per_position: vec![0.1, 0.9],
            vocab_size: 2,
            calls: 0,
        };
        let out = greedy_decode(&[7], 99, /*max_len*/ 4, step, &NoCancel).unwrap();
        assert_eq!(out.len(), 4);
        assert_eq!(out, vec![7, 1, 1, 1]);
    }

    #[test]
    fn greedy_respects_cancel_probe() {
        // Cancel after 2 iterations — expect prefix + 2 generated tokens.
        struct AfterN(std::cell::Cell<usize>, usize);
        impl CancelProbe for AfterN {
            fn is_cancelled(&self) -> bool {
                let c = self.0.get();
                self.0.set(c + 1);
                c >= self.1
            }
        }
        let step = ConstStep {
            logits_per_position: vec![0.1, 0.9],
            vocab_size: 2,
            calls: 0,
        };
        let cancel = AfterN(std::cell::Cell::new(0), 2);
        let out = greedy_decode(&[7], 99, 10, step, &cancel).unwrap();
        // 2 iterations completed before cancel → 1 + 2 = 3 tokens.
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn greedy_propagates_step_error() {
        struct AlwaysFails;
        impl DecoderStep for AlwaysFails {
            fn step(&mut self, _: &[i64]) -> Result<DecoderStepOutput, DecodeError> {
                Err(DecodeError::Callback("simulated inference-provider failure".into()))
            }
        }
        let err = greedy_decode(&[7], 99, 10, AlwaysFails, &NoCancel).unwrap_err();
        assert!(matches!(err, DecodeError::Callback(_)));
    }

    #[test]
    fn greedy_detects_shape_mismatch() {
        // Return logits with vocab_size=10 but declare vocab_size=5 —
        // caught before argmax.
        struct BadShape;
        impl DecoderStep for BadShape {
            fn step(&mut self, input_ids: &[i64]) -> Result<DecoderStepOutput, DecodeError> {
                let seq_len = input_ids.len();
                Ok(DecoderStepOutput {
                    logits: vec![0.5; seq_len * 10],
                    vocab_size: 5, // lie
                })
            }
        }
        let err = greedy_decode(&[7], 99, 10, BadShape, &NoCancel).unwrap_err();
        assert!(matches!(err, DecodeError::ShapeMismatch { .. }));
    }

    #[test]
    fn argmax_tolerates_nans() {
        // NaN at index 0 doesn't shadow the real max at index 2.
        let xs = [f32::NAN, 0.1, 0.9, 0.5];
        assert_eq!(argmax(&xs).unwrap(), 2);
    }

    #[test]
    fn argmax_rejects_all_nan_slice() {
        let xs = [f32::NAN, f32::NAN];
        assert!(matches!(argmax(&xs).unwrap_err(), DecodeError::EmptyLogits));
    }
}
