# Piper within-decode streaming — what it would take

Sentence-level streaming lives at
`piper-actor-driver --stream-chunks` (commit `05b8e07`) and
gives a **3.5× first-chunk-latency win** on multi-sentence
input via client-side splitting.  This document scopes what
would be required to go from sentence-level to within-decode
streaming (partial audio yielded mid-decode within a single
sentence's forward pass).

## Three-layer change

### 1. cognition-piper decode loop (ML-level, biggest)

The current path is a single forward pass through Piper's
VITS decoder:

```rust
// cognition-piper::PiperSynthesizer::synthesize_from_phoneme_ids
let outputs = session.run(inputs)?;   // ← blocks until full audio
```

VITS's decoder is a HiFi-GAN generator: a fixed-topology
CNN that consumes all conditioning features at once and
emits all audio samples at once.  Making it emit chunks
mid-decode is model surgery:

- Split the generator into an autoregressive-friendly
  chunked variant (the model's causal receptive field
  determines the minimum chunk size).
- Retrain (or LoRA-adapt) so chunk boundaries don't
  audibly click.
- Re-export as ONNX with a `receive-N-samples,
  emit-M-samples` interface.

This is weeks of ML work, and the retrained model would be
a distinct on-disk artifact.  Multiple upstream projects
(streaming-VITS, StreamPiperVITS, etc.) have done pieces of
this — none are drop-in yet.

### 2. Girder Runtime::call_streaming API (host-level, medium)

Girder's host WIT for guests already supports multi-reply
per correlation semantically:

```wit
// wit/actor.wit
reply: func(correlation: correlation-id, payload: list<u8>)
       -> result<_, send-error>;
```

Nothing in the WIT forbids the guest from calling `reply`
multiple times with the same correlation.  But the driver
side of `Runtime::call(name, method, payload)` currently
returns `Result<Vec<u8>, CallError>` — a single reply.

The addition needed is a sibling `Runtime::call_streaming`
that returns something like:

```rust
pub async fn call_streaming(
    &self,
    name: &ActorName,
    method: &str,
    payload: Vec<u8>,
) -> Result<impl Stream<Item = Result<Vec<u8>, CallError>>, CallError>;
```

Router changes: correlate ALL replies to the caller's stream
until the guest either (a) sends a final marker reply or (b)
returns from the current `handle`/`run` turn.  A "final"
marker is the natural termination signal (`reply-final`
verb, or a length-0 payload convention).

### 3. Guest loop-actor with multi-reply (guest-level, smallest)

`warm-classify-actor` is a turn-actor today.  A streaming
variant would be a loop-actor:

```rust
impl LoopGuest for Component {
    fn init(args: Vec<u8>) -> Result<(), ActorError> { /* ... */ }

    fn run() -> Result<(), ActorError> {
        loop {
            let msg = host::recv();
            match msg.message_type.as_str() {
                "synthesize-streaming" => {
                    let inputs = decode(&msg.payload)?;
                    session.run_streaming(inputs, |partial| {
                        host::reply(msg.correlation, partial.to_bytes())
                    });
                    host::reply(msg.correlation, EMPTY_FINAL_MARKER);
                }
                _ => { /* ... */ }
            }
        }
    }
}
```

`session.run_streaming` requires layer 1 (the ML change) —
without it there's no partial audio to emit.

## Why the pattern already deployed suffices for most callers

The sentence-level pattern that ships today (`--stream-chunks`)
delivers **3.5× first-audio latency reduction** on typical
multi-sentence paragraphs.  For most realtime-TTS deployments
(assistant responses, screen-readers, IVR), sentence chunks
are the natural unit anyway:

- Human perceives sentence boundaries as speech units.
- Chunk-1 starts playing while chunk-2 is decoding — the
  perceived latency is decode-of-chunk-1, not decode-of-all.
- Voice conditioning stays consistent across chunks (unlike
  within-decode chunks, which need retraining to avoid
  audible seams).

The gap the within-decode work closes is **single-sentence
mid-utterance** streaming — usable for very long inputs where
chunking mid-sentence would break intelligibility.  A niche
enough case that the ML-side investment (§1) is the load-
bearing prerequisite before Girder or the actor need to move.

## Recommendation

Keep sentence-level as the pilot's streaming ceiling.  Track
within-decode streaming as an ML upstream dependency, not a
Girder / actor deficiency — the host machinery is ready when
the model side catches up.
