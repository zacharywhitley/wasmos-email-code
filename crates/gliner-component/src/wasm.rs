//! Wall-1 (2026-08-15) — WIT surface mirrors embed's exact flat-wire
//! shape as a last-resort workaround for the runtime-guest
//! interaction that traps in `wasi_snapshot_preview1::State::
//! descriptors` on this specific composition. See wit/ner.wit for
//! the design rationale and expected re-idealisation path.

use crate::bindings;
use crate::bindings::exports::tegmentum::ai::ner::{Guest, NerHint};
use crate::bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};
// Retrofit: tokenizer crosses `tegmentum:tokenizer/tokenizer-source`
// (resource-based, cognition-native) instead of the legacy
// `hf:tokenizers/tokenizer-interface` (~/git/tokenizers-wasm).  Same
// runtime-bytes ownership stance; see wit/world.wit
// `world embedder-gliner` for the migration rationale.
use crate::bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

/// Local error taxonomy — the WIT surface exports a plain `string`
/// err type to sidestep a wasm-cm runtime trap on
/// `result<*, variant-of-string-payloads>`. This enum wraps the tag
/// + message and formats them as `"<tag>: <message>"` at the WIT
/// boundary. See wit/ner.wit's "Wire footnote".
#[derive(Debug)]
pub enum NerError {
    InvalidInput(String),
    InferenceFailed(String),
    Unsupported(String),
}

impl NerError {
    fn to_wire(&self) -> String {
        match self {
            Self::InvalidInput(m) => format!("invalid-input: {m}"),
            Self::InferenceFailed(m) => format!("inference-failed: {m}"),
            Self::Unsupported(m) => format!("unsupported: {m}"),
        }
    }
}

use crate::decode::{
    decode_bio_spans, decode_span_classifier_words, Span, TokenOffset, WordOffset,
};
use crate::prompt::{self, build_prompt, PromptTokens};
use crate::words::{split_words, Word};

#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

struct Component;

// Must match the driver's mount key in web/src/adopt/gliner.js and the
// smoke script's `provideModelBytes(name, ...)` argument — this is the
// path prefix (`/models/<MODEL_NAME>/model.onnx`) that the in-memory
// WASI FS provider serves bytes under, not a semantic identifier.
const MODEL_NAME: &str = "gliner_medium-v2.1";
const GRAPH_NAME: &str = "default";
const INPUT_IDS: &str = "input_ids";
const ATTENTION_MASK: &str = "attention_mask";
const TOKEN_TYPE_IDS: &str = "token_type_ids";
const WORDS_MASK: &str = "words_mask";
const TEXT_LENGTHS: &str = "text_lengths";
const SPAN_IDX: &str = "span_idx";
const SPAN_MASK: &str = "span_mask";
const OUTPUT_LOGITS: &str = "logits";
const MAX_SEQ_LEN: usize = 512;
const DEFAULT_THRESHOLD: f32 = 0.5;
/// Default max span width for span-classifier models (matches
/// `urchade/gliner_medium-v2.1`'s `max_width: 12` in
/// gliner_config.json, which is the standard for this family).
const DEFAULT_MAX_SPAN_WIDTH: usize = 12;

impl Guest for Component {
    fn predict_entities(
        request_json: String,
        _hint: NerHint,
        max_spans: Option<u32>,
    ) -> Result<Vec<f32>, String> {
        // WALL-1 (2026-08-15): this call currently traps in the
        // wasm-cm runtime-guest at `inf::load`. The wire shape and
        // the Rust decoder are validated (22/22 unit tests + Python
        // reference fixture); the block is a composition-level
        // interaction between gliner_component and
        // inference_provider_ort that doesn't appear when
        // embed_component takes the same code path. Extensive
        // diagnostic matrix ruled out shape, serde inclusion, and
        // per-call plumbing. See docs/gliner-wall-1-runtime-block.md.
        predict_entities_inner(request_json, max_spans).map_err(|e| e.to_wire())
    }
}

fn predict_entities_inner(
    request_json: String,
    max_spans: Option<u32>,
) -> Result<Vec<f32>, NerError> {
    let req: serde_json::Value = serde_json::from_str(&request_json).map_err(|e| {
        NerError::InvalidInput(format!("request-json parse: {e}"))
    })?;
        let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let labels_csv = req.get("labels-csv").and_then(|v| v.as_str()).unwrap_or("");
        let threshold = req
            .get("threshold")
            .and_then(|v| v.as_f64())
            .map(|f| f as f32);
        // `debug-dump: true` — when set, the guest prints every
        // input tensor + the raw output logits shape + a bounded
        // sample of the logit values to stderr, tagged with
        // `[gliner-dump]`. Wall-1 (label-attribution parity)
        // diagnostic seam — a caller with a working Python
        // gliner reference can diff tensor-by-tensor without
        // instrumenting the guest itself.
        let debug_dump = req
            .get("debug-dump")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let labels: Vec<String> = labels_csv
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

    let spans = predict_entities_impl(text, &labels, threshold, debug_dump)?;
    let take = max_spans.map(|n| n as usize).unwrap_or(usize::MAX).min(spans.len());
    let mut out: Vec<f32> = Vec::with_capacity(take * 4);
    for span in spans.iter().take(take) {
        let label_idx = labels
            .iter()
            .position(|l| l == &span.label)
            .unwrap_or(usize::MAX);
        out.push(span.start as f32);
        out.push(span.end as f32);
        out.push(label_idx as f32);
        out.push(span.score);
    }
    Ok(out)
}

fn predict_entities_impl(
    text: &str,
    labels: &[String],
    threshold: Option<f32>,
    debug_dump: bool,
) -> Result<Vec<Span>, NerError> {
    if text.is_empty() {
        return Err(NerError::InvalidInput("input text is empty".into()));
    }
    if labels.is_empty() {
        return Err(NerError::InvalidInput(
            "labels list is empty; caller must supply at least one label".into(),
        ));
    }
    let thr = threshold.unwrap_or(DEFAULT_THRESHOLD);
    if !thr.is_finite() || !(0.0..=1.0).contains(&thr) {
        return Err(NerError::InvalidInput(format!(
            "threshold {thr} outside [0.0, 1.0]"
        )));
    }
    let approx_label_toks = prompt::approx_label_token_count(labels);
    if approx_label_toks >= MAX_SEQ_LEN {
        return Err(NerError::Unsupported(format!(
            "labels alone approx {approx_label_toks} tokens, exceeds max seq {MAX_SEQ_LEN}"
        )));
    }

    let model = inf::load(MODEL_NAME).map_err(|e| {
        NerError::InferenceFailed(format!("load({MODEL_NAME}) failed: {}", err_display(&e)))
    })?;

    let tokenizer_bytes = model.metadata("tokenizer.json").ok_or_else(|| {
        NerError::InferenceFailed(
            "model metadata 'tokenizer.json' missing".into(),
        )
    })?;
    let tokenizer_json = std::str::from_utf8(&tokenizer_bytes).map_err(|e| {
        NerError::InferenceFailed(format!("tokenizer.json is not UTF-8: {e}"))
    })?;
    let tokenizer = TokenizerHandle::from_json(&tokenizer_json.to_string())
        .map_err(|e| {
            NerError::InferenceFailed(format!(
                "tokenizer-source::from-json failed: {}",
                tokenizer_err_display(&e)
            ))
        })?;

    let prompt_tokens = PromptTokens::default();
    let prompt_str = build_prompt(&prompt_tokens, labels, text);
    let prompt_prefix_bytes = (prompt_str.len() - text.len()) as u32;

    // WIT hardcodes add-special-tokens=true (matches the old
    // hf:tokenizers call site's `true` argument).
    let encoding = tokenizer.encode(&prompt_str).map_err(|e| {
        NerError::InvalidInput(format!(
            "tokenizer.encode failed: {}",
            tokenizer_err_display(&e)
        ))
    })?;
    let raw_len = encoding.ids.len();
    if raw_len == 0 {
        return Err(NerError::InvalidInput("tokenizer produced zero tokens".into()));
    }
    if raw_len > MAX_SEQ_LEN {
        return Err(NerError::Unsupported(format!(
            "tokenized prompt {raw_len} > max {MAX_SEQ_LEN}"
        )));
    }
    let seq_len = raw_len;

    // GLiNER's decode.rs walks per-token offsets to map spans back
    // to character offsets — if the tokenizer failed to track them
    // (stringcheese's tegmentum:tokenizer contract: "empty when
    // not tracked"), reject at the boundary rather than emit
    // gibberish spans downstream.
    if encoding.offsets.len() < seq_len {
        return Err(NerError::InferenceFailed(format!(
            "tokenizer did not populate offsets ({} tracked for {seq_len} ids); \
             gliner needs offsets to map token spans back to character spans",
            encoding.offsets.len()
        )));
    }

    let mut text_token_start = seq_len;
    for (i, off) in encoding.offsets.iter().take(seq_len).enumerate() {
        if off.start >= prompt_prefix_bytes {
            text_token_start = i;
            break;
        }
    }
    if text_token_start >= seq_len {
        return Err(NerError::InferenceFailed(
            "no text-side tokens after <<SEP>>".into(),
        ));
    }

    let ids: Vec<u32> = encoding.ids[..seq_len].to_vec();
    // tegmentum:tokenizer models attention_mask as `list<bool>` (vs
    // hf:tokenizers' `list<u32>`); convert here so the tensor-
    // building code below stays u32-typed.
    let attention_mask: Vec<u32> = encoding.attention_mask[..seq_len]
        .iter()
        .map(|&b| u32::from(b))
        .collect();

    let declared = model.input_names(GRAPH_NAME);
    let is_span_classifier = declared.iter().any(|n| n == SPAN_IDX);

    // For span-classifier models the entire tensor construction is
    // WORD-space aware — we need our own words list (matching
    // GLiNER's `WhitespaceTokenSplitter`) both to build `words_mask`
    // (0 for label-block subwords / 1..N for first subword of each
    // text word / 0 for continuation subwords) and later to map
    // word-indexed logits back to char offsets in the caller's text.
    //
    // For the token-BIO path (multitask) `words` is unused; keep the
    // pre-existing boolean-start `words_mask` derived from the
    // tokenizer's `word_ids` — the multitask model has proven that
    // shape works and we're not touching its call path.
    let words: Vec<Word> = if is_span_classifier { split_words(text) } else { Vec::new() };
    let num_words = words.len();

    // hf:tokenizers used to emit a per-token `word_ids: list<option<
    // u32>>` shape that named "first subword of a new word" via
    // `word_ids[i] != word_ids[i-1] && word_ids[i] != None`.  The
    // tegmentum:tokenizer WIT does not carry word ids (a subword
    // tokenizer's word grouping is a downstream concern), so derive
    // the same mask from offsets + the source text directly:
    //
    //   * A subword is a word start when it is not a special token
    //     (offset != (0,0) except at i == 0) AND either it is the
    //     first non-special token, OR the source byte at
    //     offset.start is whitespace, OR the previous subword was
    //     special.
    //
    // For DeBERTa v3 SentencePiece + Metaspace the first subword of
    // each word carries the leading space in its offset (offset (4,
    // 10) for " Gates" per the span-classifier docstring below), so
    // whitespace-anchored detection lines up with the pre-tokenizer
    // that populated word_ids upstream.
    let prompt_bytes = prompt_str.as_bytes();
    let mut words_mask_bio: Vec<i64> = Vec::with_capacity(seq_len);
    let mut prev_was_special = true;
    for (i, off) in encoding.offsets.iter().take(seq_len).enumerate() {
        let (s, e) = (off.start as usize, off.end as usize);
        let is_special = s == 0 && e == 0 && i != 0;
        if is_special {
            words_mask_bio.push(0);
            prev_was_special = true;
            continue;
        }
        let starts_word = if prev_was_special {
            1
        } else {
            // Whitespace at the subword's start byte marks a new
            // word (the Metaspace convention above).  s == 0 gets
            // treated as a word start via prev_was_special on the
            // first non-special token.
            match prompt_bytes.get(s) {
                Some(b) if b.is_ascii_whitespace() => 1,
                _ => 0,
            }
        };
        words_mask_bio.push(starts_word);
        prev_was_special = false;
    }

    // Span-classifier `words_mask`: locate which of our own text words
    // each subword lands inside via char-offset containment, then
    // number the FIRST subword of each word 1..num_words and mark
    // continuation subwords (and everything in the label block) 0.
    // Matches the intercepted Python `[0]*10, 1..9, 0` shape exactly
    // for the reference input.
    let words_mask_span: Vec<i64> = if is_span_classifier {
        let mut out = Vec::with_capacity(seq_len);
        let mut last_word_idx: Option<usize> = None;
        for (i, off) in encoding.offsets.iter().take(seq_len).enumerate() {
            let (s, e) = (off.start, off.end);
            // Special/label-block subwords: offset entirely in prefix,
            // or degenerate (0,0) for [CLS]/[SEP], or zero-width.
            if e <= prompt_prefix_bytes || (s == 0 && e == 0 && i != 0) || s == e {
                out.push(0);
                continue;
            }
            // The DeBERTa SentencePiece BPE emits subword offsets that
            // INCLUDE the leading whitespace (e.g. " Gates" reports
            // offset (4, 10) rather than (5, 10)). Anchoring on `s`
            // alone misses the word when `s` points at a space.
            // Anchor on the last actual character (e-1) instead, so we
            // land inside the word regardless of the leading-space
            // convention. Any overlap semantics fall out of this because
            // word offsets are non-overlapping.
            // `e > prompt_prefix_bytes` guaranteed by the guard above.
            let anchor = (e - 1) - prompt_prefix_bytes;
            let word_idx = words
                .iter()
                .position(|w| w.start <= anchor && anchor < w.end);
            match word_idx {
                Some(k) => {
                    if last_word_idx == Some(k) {
                        out.push(0);
                    } else {
                        out.push((k as i64) + 1);
                        last_word_idx = Some(k);
                    }
                }
                None => out.push(0),
            }
        }
        out
    } else {
        Vec::new()
    };

    let shape = vec![1u32, seq_len as u32];
    let mut inputs = vec![
        NamedTensor {
            name: INPUT_IDS.into(),
            value: Tensor {
                shape: shape.clone(),
                data: TensorData::Int64(ids.iter().map(|&x| x as i64).collect()),
            },
        },
        NamedTensor {
            name: ATTENTION_MASK.into(),
            value: Tensor {
                shape: shape.clone(),
                data: TensorData::Int64(attention_mask.iter().map(|&x| x as i64).collect()),
            },
        },
    ];
    // Some GLiNER exports (medium-v2.1 span classifier) declare
    // `token_type_ids`; the Python reference passes an all-zeros tensor.
    if declared.iter().any(|n| n == TOKEN_TYPE_IDS) {
        inputs.push(NamedTensor {
            name: TOKEN_TYPE_IDS.into(),
            value: Tensor {
                shape: shape.clone(),
                data: TensorData::Int64(vec![0i64; seq_len]),
            },
        });
    }
    if declared.iter().any(|n| n == WORDS_MASK) {
        let wm = if is_span_classifier { words_mask_span.clone() } else { words_mask_bio };
        inputs.push(NamedTensor {
            name: WORDS_MASK.into(),
            value: Tensor {
                shape: shape.clone(),
                data: TensorData::Int64(wm),
            },
        });
    }
    if declared.iter().any(|n| n == TEXT_LENGTHS) {
        // ORT metadata says text_lengths shape is [batch, value] —
        // rank 2 with the value dim carrying the count. Python sends
        // the WORD count (not subword count) here — confirmed by
        // intercepting model.forward on gliner_medium-v2.1.
        let value: i64 = if is_span_classifier {
            num_words as i64
        } else {
            (seq_len - text_token_start) as i64
        };
        inputs.push(NamedTensor {
            name: TEXT_LENGTHS.into(),
            value: Tensor {
                shape: vec![1u32, 1u32],
                data: TensorData::Int64(vec![value]),
            },
        });
    }
    // Span-classifier models (e.g. gliner_medium-v2.1) require
    // pre-enumerated (start_word, end_word) pairs in WORD SPACE
    // (not subword token space). The Python data-processor emits
    // `for start in 0..num_words: for offset in 0..max_width: (start, start+offset)`
    // — INCLUSIVE end word index — via `prepare_span_idx`; num_spans
    // = num_words * max_width. Spans that extend past `num_words`
    // are still emitted and masked out via `span_mask`.
    if is_span_classifier {
        let max_span_width = DEFAULT_MAX_SPAN_WIDTH;
        let num_spans = num_words * max_span_width;
        let mut span_idx_flat: Vec<i64> = Vec::with_capacity(num_spans * 2);
        let mut span_mask_flat: Vec<u8> = Vec::with_capacity(num_spans);
        for start in 0..num_words {
            for offset in 0..max_span_width {
                let end = start + offset;
                span_idx_flat.push(start as i64);
                span_idx_flat.push(end as i64);
                span_mask_flat.push(if end < num_words { 1 } else { 0 });
            }
        }
        inputs.push(NamedTensor {
            name: SPAN_IDX.into(),
            value: Tensor {
                shape: vec![1u32, num_spans as u32, 2u32],
                data: TensorData::Int64(span_idx_flat),
            },
        });
        if declared.iter().any(|n| n == SPAN_MASK) {
            // Send as INT64 (not uint8) because the wasm-cm marshal
            // path for `list<u8>` payloads of `tensor-data::uint8`
            // silently drops values (arrives as all zeros on the JS
            // host side — verified with the [wit->ort] diag). Int64
            // marshals correctly, and the JS `witTensorToOrtTensor`
            // coerces the int64 array to an ORT `bool` tensor when the
            // input name is `span_mask`. See
            // `web/src/adopt/onnx-runtime-impl.js`.
            inputs.push(NamedTensor {
                name: SPAN_MASK.into(),
                value: Tensor {
                    shape: vec![1u32, num_spans as u32],
                    data: TensorData::Int64(span_mask_flat.iter().map(|&x| x as i64).collect()),
                },
            });
        }
    }

    if debug_dump {
        dump_inputs(text, labels, &prompt_str, prompt_prefix_bytes, &words, &inputs);
    }

    let outputs = inf::invoke(&model, GRAPH_NAME, &inputs).map_err(|e| {
        NerError::InferenceFailed(format!("invoke('{GRAPH_NAME}') failed: {}", err_display(&e)))
    })?;

    let (logits, logits_shape) = take_f32_by_name(&outputs, OUTPUT_LOGITS)?;

    if debug_dump {
        dump_logits(&logits, &logits_shape, is_span_classifier, labels.len());
    }
    if logits_shape.len() != 4 {
        return Err(NerError::InferenceFailed(format!(
            "unexpected logits shape {logits_shape:?}"
        )));
    }

    // Dispatch to the right decoder based on architecture (which we
    // already detected via `is_span_classifier` above).
    // Span-classifier output: [batch, num_words, max_span_width, num_classes]
    //   — confirmed against gliner_medium-v2.1 (logits.shape ==
    //     (1, num_words=9, max_width=12, num_labels=4) for the ref input).
    // Token-BIO output:       [num_labels, batch, seq, 3]
    if is_span_classifier {
        let batch = logits_shape[0] as usize;
        let out_words = logits_shape[1] as usize;
        let out_max_width = logits_shape[2] as usize;
        let num_classes = logits_shape[3] as usize;
        if batch != 1 {
            return Err(NerError::Unsupported(format!(
                "batch={batch}, only 1 supported"
            )));
        }
        if num_classes != labels.len() {
            return Err(NerError::InferenceFailed(format!(
                "num_classes {num_classes} != labels count {}",
                labels.len()
            )));
        }
        if out_words != num_words {
            return Err(NerError::InferenceFailed(format!(
                "logits num_words {out_words} != caller num_words {num_words}"
            )));
        }
        let word_offsets: Vec<WordOffset> =
            words.iter().cloned().map(WordOffset::from).collect();
        return Ok(decode_span_classifier_words(
            &logits,
            num_words,
            out_max_width,
            num_classes,
            &word_offsets,
            labels,
            thr,
        ));
    }

    // Token-BIO path (multitask): [num_labels, batch, seq, 3]
    let num_labels_out = logits_shape[0] as usize;
    let batch = logits_shape[1] as usize;
    let out_seq = logits_shape[2] as usize;
    let channels = logits_shape[3] as usize;
    if batch != 1 {
        return Err(NerError::Unsupported(format!("batch={batch}, only 1 supported")));
    }
    if channels != 3 {
        return Err(NerError::InferenceFailed(format!("channels={channels}, expected 3")));
    }
    if num_labels_out != labels.len() {
        return Err(NerError::InferenceFailed(format!(
            "num_labels {} != labels count {}",
            num_labels_out,
            labels.len()
        )));
    }

    let token_offsets: Vec<TokenOffset> = encoding
        .offsets
        .iter()
        .take(out_seq)
        .map(|o| TokenOffset { start: o.start, end: o.end })
        .collect();

    Ok(decode_bio_spans(
        &logits,
        num_labels_out,
        out_seq,
        &token_offsets,
        text_token_start,
        prompt_prefix_bytes,
        labels,
        thr,
    ))
}

fn take_f32_by_name(outputs: &[NamedTensor], name: &str) -> Result<(Vec<f32>, Vec<u32>), NerError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .ok_or_else(|| NerError::InferenceFailed(format!("missing output tensor: {name}")))?;
    match &nt.value.data {
        TensorData::Float32(v) => Ok((v.clone(), nt.value.shape.clone())),
        other => Err(NerError::InferenceFailed(format!(
            "output '{name}' has wrong dtype: {:?}",
            std::mem::discriminant(other)
        ))),
    }
}

fn err_display(e: &InferenceError) -> String {
    match e {
        InferenceError::ModelNotFound(s) => format!("model-not-found: {s}"),
        InferenceError::UnknownGraph(s) => format!("unknown-graph: {s}"),
        InferenceError::InvalidInput(s) => format!("invalid-input: {s}"),
        InferenceError::ExecutionFailed(s) => format!("execution-failed: {s}"),
        InferenceError::Unsupported(s) => format!("unsupported: {s}"),
    }
}

fn tokenizer_err_display(
    e: &bindings::tegmentum::tokenizer::tokenizer_source::TokenizerError,
) -> String {
    use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerError as TE;
    match e {
        TE::InvalidUtf8 => "invalid-utf8".into(),
        TE::UnknownToken(s) => format!("unknown-token: {s}"),
        TE::DisallowedSpecialToken(s) => format!("disallowed-special-token: {s}"),
        TE::VocabularyMismatch => "vocabulary-mismatch".into(),
        TE::Other(s) => format!("other: {s}"),
    }
}

/// Wall-1 label-attribution diagnostic — dump every input tensor
/// to stderr so a caller can diff tensor-by-tensor against a
/// Python gliner reference. Called only when the request-json
/// includes `"debug-dump": true`.
///
/// Output shape (line-per-tensor, tagged with `[gliner-dump]` so
/// downstream tooling can grep):
///
/// ```text
/// [gliner-dump] text=... labels=[...] prompt_prefix_bytes=N num_words=M
/// [gliner-dump] words=[(start,end), ...]
/// [gliner-dump] tensor input_ids shape=[..] data=[..]
/// [gliner-dump] tensor attention_mask shape=[..] data=[..]
/// [gliner-dump] tensor words_mask shape=[..] data=[..]
/// [gliner-dump] tensor text_lengths shape=[..] data=[..]
/// [gliner-dump] tensor span_idx shape=[..] data=[.. first-64 ..]
/// [gliner-dump] tensor span_mask shape=[..] data=[.. first-64 ..]
/// ```
fn dump_inputs(
    text: &str,
    labels: &[String],
    prompt: &str,
    prompt_prefix_bytes: u32,
    words: &[Word],
    inputs: &[NamedTensor],
) {
    eprintln!(
        "[gliner-dump] text={text:?} labels={labels:?} prompt_prefix_bytes={prompt_prefix_bytes} num_words={}",
        words.len()
    );
    let ppb = prompt_prefix_bytes as usize;
    eprintln!(
        "[gliner-dump] prompt_len={} prompt_prefix={:?}",
        prompt.len(),
        &prompt[..ppb.min(prompt.len())]
    );
    let word_pairs: Vec<(u32, u32)> = words.iter().map(|w| (w.start, w.end)).collect();
    eprintln!("[gliner-dump] words={word_pairs:?}");
    for t in inputs {
        match &t.value.data {
            TensorData::Int64(v) => {
                let sample: Vec<i64> = v.iter().take(128).copied().collect();
                eprintln!(
                    "[gliner-dump] tensor {} shape={:?} data(first {})={:?}",
                    t.name,
                    t.value.shape,
                    sample.len(),
                    sample,
                );
            }
            TensorData::Float32(v) => {
                let sample: Vec<f32> = v.iter().take(64).copied().collect();
                eprintln!(
                    "[gliner-dump] tensor {} shape={:?} data(first {})={:?}",
                    t.name,
                    t.value.shape,
                    sample.len(),
                    sample,
                );
            }
            other => {
                eprintln!(
                    "[gliner-dump] tensor {} shape={:?} data=<other:{:?}>",
                    t.name, t.value.shape, other
                );
            }
        }
    }
}

/// Wall-1 label-attribution diagnostic — dump the raw logits
/// shape + a per-word top-class summary. Prints one line per
/// (word, span_offset) with argmax class + its sigmoid score
/// so a caller can spot label-index confusion vs Python.
fn dump_logits(
    logits: &[f32],
    shape: &[u32],
    is_span_classifier: bool,
    num_classes: usize,
) {
    eprintln!(
        "[gliner-dump] logits shape={:?} count={} min={} max={} sigmoid-mean={}",
        shape,
        logits.len(),
        logits.iter().cloned().fold(f32::INFINITY, f32::min),
        logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max),
        {
            let s: f32 = logits.iter().map(|x| 1.0 / (1.0 + (-x).exp())).sum();
            s / logits.len().max(1) as f32
        }
    );
    if !is_span_classifier || shape.len() != 4 {
        return;
    }
    let num_words = shape[1] as usize;
    let max_width = shape[2] as usize;
    let ix = |w: usize, o: usize, c: usize| -> f32 {
        logits[(w * max_width + o) * num_classes + c]
    };
    for w in 0..num_words {
        for o in 0..max_width {
            let mut best_c = 0usize;
            let mut best_p = f32::NEG_INFINITY;
            for c in 0..num_classes {
                let l = ix(w, o, c);
                if l > best_p {
                    best_p = l;
                    best_c = c;
                }
            }
            let sig = 1.0 / (1.0 + (-best_p).exp());
            if sig >= 0.3 {
                eprintln!(
                    "[gliner-dump] logit w={w} o={o} argmax_class={best_c} sigmoid={sig:.4}",
                );
            }
        }
    }
}

bindings::export!(Component with_types_in bindings);
