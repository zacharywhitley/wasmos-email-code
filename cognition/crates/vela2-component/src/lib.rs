// Vela 2.0 semantic-routing / decision-model guest.
//
// Exports `tegmentum:ai/vela2-decide` with Choice / Noul / Set
// verbs.  Backbone is the vllm-sr/Vela-2.0-0.3B 22-layer ModernBERT
// encoder exported to ONNX (apache-2.0, multilingual, 8K-32K
// context) driven through host:onnx-runtime.  See
// docs/vela2-integration-plan-2026-10-09.md.
//
// Native-host builds (cargo test on macOS/Linux) only need the rlib;
// wit-bindgen's output references wasm-only extern symbols which the
// native linker can't satisfy — gate the component body on
// target_family = "wasm".  Same pattern as sibling classifier crates.

pub mod windowing;
pub mod schema;

#[cfg(target_family = "wasm")]
mod component {
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "vela2-decider",
        path: "../../wit",
        generate_all,
    });
}

#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::vela2_decide::{
    BatchIter, Guest, GuestBatchIter, Vela2BatchAnswer, Vela2BatchQuestion, Vela2ChoiceResult,
    Vela2Error, Vela2Label, Vela2QuestionKind, Vela2ScoreResult, Vela2SetResult, Vela2Span,
    Vela2State,
};
use std::cell::RefCell;

/// Backing state for the `batch-iter` resource.  Pre-computed
/// batch answers in question order; `next()` pops the front.
pub struct Vela2BatchIter {
    answers: RefCell<std::collections::VecDeque<Vela2BatchAnswer>>,
}

impl GuestBatchIter for Vela2BatchIter {
    fn next(&self) -> Option<Vela2BatchAnswer> {
        self.answers.borrow_mut().pop_front()
    }
}
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};
use bindings::tegmentum::tokenizer::tokenizer_source::TokenizerHandle;

const MODEL_NAME: &str = "vela2-decide";
const DEFAULT_GRAPH: &str = "default";

thread_local! {
    /// Caches the handle to `tegmentum:ai/inference.model` the component
    /// gets back from `inf::load(MODEL_NAME)`.  Without this, every
    /// Vela 2.0 verb (choice/noul/set/score/span/batch) does three
    /// `inf::load` calls — one per `load_calibration()`,
    /// `load_tokenizer()`, `run_vela2_outputs()` — and each `inf::load`
    /// re-reads the full 623 MB fp16 ONNX bundle across the WIT
    /// boundary.  Through the second-stage browser-composed artifact
    /// (where the bytes travel via `host:artifact-service`), that cost
    /// is tens of seconds per load — so without caching the browser
    /// lane sees 60+ reloads for one drift bench and runs for over an
    /// hour.  Caching keeps the amortised cost to a single load.
    ///
    /// Wasm32-wasip2 is single-threaded, so `thread_local!` is a
    /// per-component-instance singleton here.
    static CACHED_MODEL: RefCell<Option<inf::Model>> = RefCell::new(None);
}

/// Run `f` with a borrow of the cached Model, loading on first use.
///
/// Reseeds the cache on `InferenceError` to recover from load failures
/// (e.g. transient host:artifact-service unavailability) rather than
/// treating a single failure as permanent.
fn with_model<R>(
    f: impl FnOnce(&inf::Model) -> R,
) -> Result<R, InferenceError> {
    CACHED_MODEL.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(inf::load(MODEL_NAME)?);
        }
        Ok(f(slot.as_ref().expect("just loaded")))
    })
}

// Vela 2.0 ships with ModernBERT RoPE pre-trained at 8192 position
// embeddings; the ONNX export rejects longer sequences at the
// gather kernel.  Callers submitting longer inputs get an
// `InvalidInput` with a specific message rather than
// implementation-defined truncation.  The Python reference
// windows the targeted part with 512-token overlap and combines
// per-window logits (avg for Choice/Noul/Score/Span; max-pool
// for Set) — that path is a planned follow-up.
const MAX_SEQ_LEN: usize = 8192;

// Vela 2.0 ONNX graph I/O (fp16-encoder-fp32-head export):
//   inputs : input_ids, attention_mask, q_index, opt_index, unit_index, ent_index
//   outputs: opt_logits (per-option), span_logits (per-token-per-label)
const IN_INPUT_IDS:     &str = "input_ids";
const IN_ATTN_MASK:     &str = "attention_mask";
const IN_Q_INDEX:       &str = "q_index";
const IN_OPT_INDEX:     &str = "opt_index";
const IN_UNIT_INDEX:    &str = "unit_index";
const IN_ENT_INDEX:     &str = "ent_index";
const OUT_OPT_LOGITS:   &str = "opt_logits";
const OUT_SPAN_LOGITS:  &str = "span_logits";

// config.json["marker_ids"] (per the Vela-2.0-0.3B release):
//   [Q] = 256000, [O] = 256001, [ABS] = 256002, [SEP_SCHEMA] = 256003,
//   [SEG_user] = 256004, [SEG_answer] = 256005, [E] = 256006,
//   [SEG_context] = 256007
const MK_Q:            u32 = 256000;
const MK_O:            u32 = 256001;
#[allow(dead_code)]
const MK_ABS:          u32 = 256002;
const MK_SEP_SCHEMA:   u32 = 256003;
const MK_SEG_USER:     u32 = 256004;
const MK_SEG_ANSWER:   u32 = 256005;
#[allow(dead_code)]
const MK_E:            u32 = 256006;
const MK_SEG_CONTEXT:  u32 = 256007;
const BOS_ID:          u32 = 2;
const EOS_ID:          u32 = 1;

// Vela 2.0 W3 schema port.  Mirror of vela2_inference.py:
// Vela2.encode → _build_question → assemble → _forward.
//
// Shape:
//   ids = [BOS, [Q], qtoks, [O], opt0_toks, [O], opt1_toks, ...,
//          [SEP_SCHEMA], [SEG_role], text_toks, EOS]
//   q_index   = [(batch=0, q_pos, pool_start, pool_end)]
//   opt_index = [(batch=0, opt_pos, own_q_idx) × num_options]
//   unit_index = [(0, 0)]  (dummy for Choice/Noul/Set — only Span uses this)
//   ent_index  = [(0, 0)]  (dummy for Choice/Noul/Set)
//
// The ONNX graph takes these 6 int64 inputs + attention_mask and
// returns opt_logits [num_options] (and span_logits — ignored here).

// Role string constants + seg_role_for are reserved for a future
// multi-segment state layout (batching with different `over` per
// question — tracked as Phase 2a.1 in the plan).  Unused today.
#[allow(dead_code)] const SEG_ROLE_USER:    &str = "user";
#[allow(dead_code)] const SEG_ROLE_ANSWER:  &str = "answer";
#[allow(dead_code)] const SEG_ROLE_CONTEXT: &str = "context";

fn seg_marker_for(over: &str) -> u32 {
    match over {
        "request" => MK_SEG_USER,       // Python contract maps request→user
        "user"    => MK_SEG_USER,
        "answer"  => MK_SEG_ANSWER,
        "context" => MK_SEG_CONTEXT,
        _         => MK_SEG_USER,
    }
}

#[allow(dead_code)]
fn seg_role_for(over: &str) -> &'static str {
    match over {
        "request" | "user" => SEG_ROLE_USER,
        "answer"           => SEG_ROLE_ANSWER,
        "context"          => SEG_ROLE_CONTEXT,
        _                  => SEG_ROLE_USER,
    }
}

fn select_state_text<'a>(state: &'a Vela2State, over: &str) -> &'a str {
    match over {
        "request" | "user" => state.request.as_deref().unwrap_or(""),
        "answer"           => state.answer .as_deref().unwrap_or(""),
        "context"          => state.context.as_deref().unwrap_or(""),
        _ => state
            .request.as_deref()
            .or(state.context.as_deref())
            .or(state.answer.as_deref())
            .unwrap_or(""),
    }
}

// Option text follows vela2_inference.py::_opt_text — `name` alone
// when description is empty, else `name: description`.
fn opt_text(key: &str, desc: &str) -> String {
    if desc.is_empty() { key.into() } else { format!("{}: {}", key, desc) }
}

fn err_display(e: &InferenceError) -> String { format!("{e:?}") }

// Calibration pulled from the model's shipped `calibration.json`.
// Python reference divides logits by `cal[f"{qtype}_temperature"]`
// before softmax (Choice/Noul/Score) / sigmoid (Set), and defaults
// the Set threshold to `cal["set_default_threshold"]`.
//
// Keys we read (Vela-2.0-0.3B release):
//     choice_temperature, noul_temperature,
//     set_temperature,    set_default_threshold,
//     score_temperature.
// Missing keys fall back to temperature = 1.0 and threshold = 0.5
// (i.e. identical to the pre-calibration behavior).
#[derive(Clone, Copy)]
struct Calibration {
    choice_t: f32,
    noul_t:   f32,
    set_t:    f32,
    score_t:  f32,
    set_thr:  f32,
}

impl Calibration {
    const fn unit() -> Self {
        Self { choice_t: 1.0, noul_t: 1.0, set_t: 1.0, score_t: 1.0, set_thr: 0.5 }
    }
}

// Minimal '"<key>": <number>' extractor.  calibration.json for this
// release is flat (five scalars at the top level) — enough that a
// 20-line scan beats pulling serde_json in.
fn find_json_number(text: &str, key: &str) -> Option<f32> {
    let needle = format!("\"{}\"", key);
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let colon = rest.find(':')? + 1;
    let after = rest[colon..].trim_start_matches([' ', '\t', '\n', '\r']);
    let end = after.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == 'e'
                                      || c == 'E' || c == '+'))
        .unwrap_or(after.len());
    after[..end].parse::<f32>().ok()
}

fn load_calibration() -> Calibration {
    let Ok(bytes) = with_model(|m| m.metadata("calibration.json"))
    else { return Calibration::unit(); };
    let Some(bytes) = bytes else { return Calibration::unit(); };
    let Ok(text) = std::str::from_utf8(&bytes) else { return Calibration::unit(); };
    let mut c = Calibration::unit();
    if let Some(v) = find_json_number(text, "choice_temperature")    { c.choice_t = v; }
    if let Some(v) = find_json_number(text, "noul_temperature")      { c.noul_t   = v; }
    if let Some(v) = find_json_number(text, "set_temperature")       { c.set_t    = v; }
    if let Some(v) = find_json_number(text, "score_temperature")     { c.score_t  = v; }
    if let Some(v) = find_json_number(text, "set_default_threshold") { c.set_thr  = v; }
    c
}

fn apply_temperature(logits: &[f32], t: f32) -> Vec<f32> {
    if t == 1.0 || t <= 0.0 { return logits.to_vec(); }
    logits.iter().map(|&l| l / t).collect()
}

fn load_tokenizer() -> Result<TokenizerHandle, Vela2Error> {
    let bytes = with_model(|m| m.metadata("tokenizer.json"))
        .map_err(|e| Vela2Error::ModelNotLoaded(format!("load: {}", err_display(&e))))?
        .ok_or_else(|| {
            Vela2Error::ModelNotLoaded("tokenizer.json missing from model metadata".into())
        })?;
    TokenizerHandle::from_bytes(&bytes)
        .map_err(|e| Vela2Error::ModelNotLoaded(format!("tokenizer parse: {e:?}")))
}

fn tokenize_text(tok: &TokenizerHandle, text: &str) -> Result<Vec<u32>, Vela2Error> {
    tok.encode(text)
        .map(|e| e.ids)
        .map_err(|e| Vela2Error::InferenceFailed(format!("tokenizer encode: {e:?}")))
}

// Encode once, keep ids + byte offsets.  Span decoding needs the
// per-token byte range to collapse adjacent tokens into words and
// to project word indices back to character offsets.
fn tokenize_with_offsets(
    tok: &TokenizerHandle,
    text: &str,
) -> Result<(Vec<u32>, Vec<(u32, u32)>), Vela2Error> {
    let enc = tok.encode(text)
        .map_err(|e| Vela2Error::InferenceFailed(format!("tokenizer encode: {e:?}")))?;
    let offsets: Vec<(u32, u32)> = enc.offsets.iter().map(|r| (r.start, r.end)).collect();
    Ok((enc.ids, offsets))
}

// Byte→character offset mapping for the targeted state field.
// Walking the string once gives us byte_pos → char_pos for the
// positions we care about (word starts + ends).  Returns a vector
// where `byte_to_char[b]` is the number of chars before byte `b`.
fn byte_to_char_map(text: &str) -> Vec<u32> {
    let mut map = Vec::with_capacity(text.len() + 1);
    map.push(0);
    for (i, _ch) in text.char_indices() {
        while map.len() <= i { map.push(*map.last().unwrap()); }
        map.push(map.last().copied().unwrap_or(0) + 1);
    }
    while map.len() <= text.len() { map.push(*map.last().unwrap()); }
    map
}

// Group state tokens into "words" using the HuggingFace-tokenizer
// convention: a new word starts whenever `offsets[i].start !=
// offsets[i-1].end` (there is a gap — whitespace — between the two
// tokens).  Returns, for each word: (first_token_index_in_part,
// start_byte, end_byte).
fn tokens_to_words(offsets: &[(u32, u32)]) -> Vec<(usize, u32, u32)> {
    let mut words: Vec<(usize, u32, u32)> = Vec::new();
    let mut cur_start_tok: usize = 0;
    let mut cur_start_byte: u32 = 0;
    let mut cur_end_byte: u32 = 0;
    let mut last_end: u32 = 0;
    for (i, &(start, end)) in offsets.iter().enumerate() {
        if i == 0 || start != last_end {
            if i > 0 {
                words.push((cur_start_tok, cur_start_byte, cur_end_byte));
            }
            cur_start_tok = i;
            cur_start_byte = start;
        }
        cur_end_byte = end;
        last_end = end;
    }
    if !offsets.is_empty() {
        words.push((cur_start_tok, cur_start_byte, cur_end_byte));
    }
    words
}

// Assemble the ONNX inputs for ONE Choice/Noul/Set question.
// Returns (input_ids, attention_mask, q_index, opt_index) all int64.
struct AssembledInputs {
    input_ids: Vec<i64>,
    attention: Vec<i64>,
    q_index: Vec<i64>,     // flat [4]: (b, q_pos, pool_start, pool_end)
    opt_index: Vec<i64>,   // flat [3 × num_opts]: (b, opt_pos, own_q_idx)
    num_opts: usize,
}

// Tokenized pieces that a one-shot or windowed Choice/Noul/Set/
// Score run shares.  Tokenized ONCE per call; the window loop
// re-slices `state_toks` without re-tokenizing.
struct ChoicePieces {
    qtoks:    Vec<u32>,
    opt_toks: Vec<Vec<u32>>,
    state_toks: Vec<u32>,
}

fn tokenize_choice_pieces(
    tok: &TokenizerHandle,
    state: &Vela2State,
    instructions: &str,
    over: &str,
    labels: &[Vela2Label],
) -> Result<ChoicePieces, Vela2Error> {
    let state_text = select_state_text(state, over);
    let qtoks = tokenize_text(tok, instructions)?;
    let opt_toks: Vec<Vec<u32>> = labels
        .iter()
        .map(|l| tokenize_text(tok, &opt_text(&l.key, &l.description)))
        .collect::<Result<_, _>>()?;
    let state_toks = tokenize_text(tok, state_text)?;
    Ok(ChoicePieces { qtoks, opt_toks, state_toks })
}

// Pure assembler from pre-tokenized pieces.  `state_toks_window`
// is the (possibly windowed) slice of the state tokens the caller
// wants to send in this forward pass; everything else is the same
// each window.
fn assemble_choice_from_tokens(
    pieces: &ChoicePieces,
    state_toks_window: &[u32],
    over: &str,
    num_labels: usize,
) -> Result<AssembledInputs, Vela2Error> {
    let seg_marker = seg_marker_for(over);
    let ChoicePieces { qtoks, opt_toks, .. } = pieces;

    // ids = [BOS] + [[Q] + qtoks] + Σ [[O] + opt_toks[i]]
    //        + [SEP_SCHEMA] + [SEG_role] + state_toks_window + [EOS]
    let mut ids: Vec<u32> = Vec::with_capacity(
        4 + 1 + qtoks.len()
          + opt_toks.iter().map(|t| 1 + t.len()).sum::<usize>()
          + 1 + 1 + state_toks_window.len() + 1,
    );
    ids.push(BOS_ID);
    let q_pos = ids.len() as i64;
    ids.push(MK_Q);
    ids.extend_from_slice(qtoks);
    let mut opt_positions: Vec<i64> = Vec::with_capacity(opt_toks.len());
    for t in opt_toks {
        opt_positions.push(ids.len() as i64);
        ids.push(MK_O);
        ids.extend_from_slice(t);
    }
    ids.push(MK_SEP_SCHEMA);
    let pool_start = ids.len() as i64;
    ids.push(seg_marker);
    ids.extend_from_slice(state_toks_window);
    let pool_end = ids.len() as i64;
    ids.push(EOS_ID);

    let seq_len = ids.len();
    if seq_len > MAX_SEQ_LEN {
        // The schema itself blows the budget — windowing can't fix
        // this; the caller needs to shrink the labels or reduce N.
        let prefix_overhead = seq_len - state_toks_window.len();
        return Err(Vela2Error::InvalidInput(format!(
            "schema prefix is {} tokens (BOS + Q + {} options + SEP + SEG + EOS); \
             the {}-token state window pushes the total to {} > {} \
             (shrink label descriptions, drop options, or split the question)",
            prefix_overhead, opt_toks.len(),
            state_toks_window.len(), seq_len, MAX_SEQ_LEN)));
    }
    let input_ids: Vec<i64> = ids.iter().map(|&v| v as i64).collect();
    let attention: Vec<i64> = vec![1; seq_len];
    let q_index: Vec<i64> = vec![0, q_pos, pool_start, pool_end];
    let mut opt_index: Vec<i64> = Vec::with_capacity(opt_positions.len() * 3);
    for pos in &opt_positions {
        opt_index.push(0);
        opt_index.push(*pos);
        opt_index.push(0);
    }
    Ok(AssembledInputs {
        input_ids,
        attention,
        q_index,
        opt_index,
        num_opts: num_labels,
    })
}


// Assembled inputs for one Span question.  Shape differs from
// Choice in two ways: (1) label markers are [E] instead of [O],
// (2) unit_index/ent_index carry real rows instead of dummies.
struct AssembledSpanInputs {
    input_ids: Vec<i64>,
    attention: Vec<i64>,
    q_index: Vec<i64>,      // flat [4]
    opt_index: Vec<i64>,    // flat [3] — one dummy row (q head reads it)
    unit_index: Vec<i64>,   // flat [2 × num_words]
    ent_index: Vec<i64>,    // flat [2 × num_labels]
    num_opts: usize,
    // `num_words` / `num_labels` / `word_char_ranges` on this
    // struct are retained for the single-window `assemble_span`
    // compat path.  The windowed span path tracks them per-window
    // on the side (via `global_word_indices`) and does not rely
    // on these.
    #[allow(dead_code)] num_words: usize,
    #[allow(dead_code)] num_labels: usize,
    #[allow(dead_code)] word_char_ranges: Vec<(u32, u32)>,
}

// Global per-Span-request context: tokenized once, re-sliced per
// window.  `words[g]` is one entry per GLOBAL word in the state;
// `word_char_ranges[g]` is its character range in `state_text`.
struct SpanGlobalContext {
    qtoks: Vec<u32>,
    label_toks: Vec<Vec<u32>>,
    state_text: String,
    state_toks: Vec<u32>,
    words: Vec<(usize, u32, u32)>,          // (first_tok_in_state, byte_lo, byte_hi)
    word_char_ranges: Vec<(u32, u32)>,
}

fn prepare_span_global(
    tok: &TokenizerHandle,
    state: &Vela2State,
    instructions: &str,
    over: &str,
    labels: &[Vela2Label],
) -> Result<SpanGlobalContext, Vela2Error> {
    let state_text = select_state_text(state, over).to_string();
    let qtoks = tokenize_text(tok, instructions)?;
    let label_toks: Vec<Vec<u32>> = labels
        .iter()
        .map(|l| tokenize_text(tok, &opt_text(&l.key, &l.description)))
        .collect::<Result<_, _>>()?;
    let (state_toks, state_offsets) = tokenize_with_offsets(tok, &state_text)?;
    let words = tokens_to_words(&state_offsets);
    if words.is_empty() {
        return Err(Vela2Error::InvalidInput(
            "span requires non-empty state text to tag".into()));
    }
    let byte_to_char = byte_to_char_map(&state_text);
    let word_char_ranges: Vec<(u32, u32)> = words.iter().map(|&(_, lo, hi)| {
        let s = byte_to_char.get(lo as usize).copied().unwrap_or(0);
        let e = byte_to_char.get(hi as usize).copied().unwrap_or(s);
        (s, e)
    }).collect();
    Ok(SpanGlobalContext {
        qtoks, label_toks, state_text, state_toks, words, word_char_ranges,
    })
}

// Build one Span window from the global context.  `tok_lo..tok_hi`
// is a half-open range over `ctx.state_toks`.  Returns the
// assembled inputs plus the global word indices this window's
// unit_index covers (in window order).
fn assemble_span_window(
    ctx: &SpanGlobalContext,
    tok_lo: usize,
    tok_hi: usize,
    over: &str,
) -> Result<(AssembledSpanInputs, Vec<usize>), Vela2Error> {
    let seg_marker = seg_marker_for(over);
    let state_toks_window = &ctx.state_toks[tok_lo..tok_hi];
    // Which global words have their first subword in [tok_lo, tok_hi)?
    let global_word_indices: Vec<usize> = ctx.words.iter().enumerate()
        .filter_map(|(gi, &(first_tok, _, _))|
            if first_tok >= tok_lo && first_tok < tok_hi { Some(gi) } else { None })
        .collect();
    // Window must contain at least one word, or the model has
    // nothing to tag — skip empty windows upstream.
    //
    // Build the ids.
    let mut ids: Vec<u32> = Vec::with_capacity(
        1 + 1 + ctx.qtoks.len()
          + ctx.label_toks.iter().map(|t| 1 + t.len()).sum::<usize>()
          + 1 + 1 + state_toks_window.len() + 1,
    );
    ids.push(BOS_ID);
    let q_pos = ids.len() as i64;
    ids.push(MK_Q);
    ids.extend_from_slice(&ctx.qtoks);
    let mut ent_positions: Vec<i64> = Vec::with_capacity(ctx.label_toks.len());
    for t in &ctx.label_toks {
        ent_positions.push(ids.len() as i64);
        ids.push(MK_E);
        ids.extend_from_slice(t);
    }
    ids.push(MK_SEP_SCHEMA);
    let pool_start = ids.len() as i64;
    ids.push(seg_marker);
    let state_tokens_start_in_full = ids.len();
    ids.extend_from_slice(state_toks_window);
    let pool_end = ids.len() as i64;
    ids.push(EOS_ID);

    let seq_len = ids.len();
    if seq_len > MAX_SEQ_LEN {
        let prefix_overhead = seq_len - state_toks_window.len();
        return Err(Vela2Error::InvalidInput(format!(
            "span window has schema prefix {} tokens + {} state tokens = {} > {} \
             (shrink labels or question text)",
            prefix_overhead, state_toks_window.len(), seq_len, MAX_SEQ_LEN)));
    }

    let input_ids: Vec<i64> = ids.iter().map(|&v| v as i64).collect();
    let attention: Vec<i64> = vec![1; seq_len];
    let q_index: Vec<i64> = vec![0, q_pos, pool_start, pool_end];
    let opt_index: Vec<i64> = vec![0, pool_start, 0];

    let mut unit_index: Vec<i64> = Vec::with_capacity(global_word_indices.len() * 2);
    let mut window_word_char_ranges: Vec<(u32, u32)> =
        Vec::with_capacity(global_word_indices.len());
    for &gi in &global_word_indices {
        let (first_tok, _, _) = ctx.words[gi];
        // Position inside this window: first_tok - tok_lo gives the
        // state-local offset, plus state_tokens_start_in_full (which
        // is where state tokens begin in the full ids stream of
        // THIS window).
        let window_local = first_tok - tok_lo;
        let pos_in_full = state_tokens_start_in_full + window_local;
        unit_index.push(0);
        unit_index.push(pos_in_full as i64);
        window_word_char_ranges.push(ctx.word_char_ranges[gi]);
    }

    let mut ent_index: Vec<i64> = Vec::with_capacity(ent_positions.len() * 2);
    for pos in &ent_positions {
        ent_index.push(0);
        ent_index.push(*pos);
    }

    Ok((
        AssembledSpanInputs {
            input_ids,
            attention,
            q_index,
            opt_index,
            unit_index,
            ent_index,
            num_opts: 1,
            num_words: global_word_indices.len().max(1),
            num_labels: ctx.label_toks.len(),
            word_char_ranges: window_word_char_ranges,
        },
        global_word_indices,
    ))
}

// Thin wrapper for the single-window case — kept at the old
// signature so existing non-windowed call sites can be swapped
// over gradually.  Returns the one window's assembled inputs
// plus the state_text (needed by the decoder for slice_chars).
#[allow(dead_code)]
fn assemble_span(
    tok: &TokenizerHandle,
    state: &Vela2State,
    instructions: &str,
    over: &str,
    labels: &[Vela2Label],
) -> Result<(AssembledSpanInputs, String), Vela2Error> {
    let ctx = prepare_span_global(tok, state, instructions, over, labels)?;
    let (inputs, _global_word_idxs) =
        assemble_span_window(&ctx, 0, ctx.state_toks.len(), over)?;
    Ok((inputs, ctx.state_text))
}

fn run_vela2_outputs(
    input_ids: Vec<i64>,
    attention: Vec<i64>,
    q_index: Vec<i64>,
    opt_index: Vec<i64>,
    unit_index: Vec<i64>,
    ent_index: Vec<i64>,
    num_opts: u32,
    num_words: u32,
    num_labels: u32,
) -> Result<Vec<NamedTensor>, Vela2Error> {
    let seq_len = input_ids.len() as u32;
    let shape_bw = vec![1u32, seq_len];
    let onnx_inputs = vec![
        NamedTensor { name: IN_INPUT_IDS.into(),
            value: Tensor { shape: shape_bw.clone(), data: TensorData::Int64(input_ids) } },
        NamedTensor { name: IN_ATTN_MASK.into(),
            value: Tensor { shape: shape_bw, data: TensorData::Int64(attention) } },
        NamedTensor { name: IN_Q_INDEX.into(),
            value: Tensor {
                shape: vec![(q_index.len() / 4) as u32, 4],
                data: TensorData::Int64(q_index),
            } },
        NamedTensor { name: IN_OPT_INDEX.into(),
            value: Tensor { shape: vec![num_opts, 3], data: TensorData::Int64(opt_index) } },
        NamedTensor { name: IN_UNIT_INDEX.into(),
            value: Tensor { shape: vec![num_words.max(1), 2], data: TensorData::Int64(unit_index) } },
        NamedTensor { name: IN_ENT_INDEX.into(),
            value: Tensor { shape: vec![num_labels.max(1), 2], data: TensorData::Int64(ent_index) } },
    ];
    with_model(|m| inf::invoke(m, DEFAULT_GRAPH, &onnx_inputs))
        .map_err(|e| Vela2Error::ModelNotLoaded(format!("load: {}", err_display(&e))))?
        .map_err(|e| Vela2Error::InferenceFailed(format!("invoke: {}", err_display(&e))))
}

fn run_vela2_opt_logits(inputs: AssembledInputs) -> Result<Vec<f32>, Vela2Error> {
    let outputs = run_vela2_outputs(
        inputs.input_ids,
        inputs.attention,
        inputs.q_index,
        inputs.opt_index,
        vec![0, 0],
        vec![0, 0],
        inputs.num_opts as u32,
        1,
        1,
    )?;
    pick_f32_output(outputs, OUT_OPT_LOGITS)
}

fn pick_f32_output(outputs: Vec<NamedTensor>, name_wanted: &str) -> Result<Vec<f32>, Vela2Error> {
    for NamedTensor { name, value } in outputs {
        if name == name_wanted {
            if let TensorData::Float32(v) = value.data {
                return Ok(v);
            }
        }
    }
    Err(Vela2Error::InferenceFailed(
        format!("'{}' output head missing or non-f32", name_wanted)))
}

// 512-token overlap between consecutive windows; matches the
// Python reference (`Vela2.encode` shrink/window loop).
const WINDOW_OVERLAP: usize = 512;

// ─── Batching (Phase 2a — homogeneous opt-head) ─────────────────

// Per-question tokenization result the batch assembler consumes.
struct BatchPieces {
    qtoks: Vec<u32>,
    opt_toks: Vec<Vec<u32>>,
    // Effective labels after per-qtype normalization (noul → yes/no;
    // score → levels as empty-description labels; set/choice/span →
    // the caller's labels passed through).  Kept here so the batch
    // post-processor can re-use them without re-deriving.
    effective_labels: Vec<Vela2Label>,
}

fn question_kind_tag(k: &Vela2QuestionKind) -> &'static str {
    match k {
        Vela2QuestionKind::Choice => "choice",
        Vela2QuestionKind::Noul   => "noul",
        Vela2QuestionKind::Set    => "set",
        Vela2QuestionKind::Score  => "score",
        Vela2QuestionKind::Span   => "span",
    }
}

fn noul_labels() -> Vec<Vela2Label> {
    vec![
        Vela2Label { key: "true".into(),  description: "the condition holds".into() },
        Vela2Label { key: "false".into(), description: "the condition does not hold".into() },
    ]
}

// Materialize the effective labels a question will use given its
// qtype.  Collapses the noul/score/choice/set/span differences
// for the batch schema (noul → literal yes/no pair; score →
// levels; the rest → caller-supplied labels).
fn effective_labels_for(q: &Vela2BatchQuestion) -> Result<Vec<Vela2Label>, Vela2Error> {
    match q.kind {
        Vela2QuestionKind::Noul => Ok(noul_labels()),
        Vela2QuestionKind::Choice
        | Vela2QuestionKind::Set
        | Vela2QuestionKind::Score
        | Vela2QuestionKind::Span => {
            if q.labels.is_empty() {
                return Err(Vela2Error::InvalidInput(format!(
                    "batch question of kind {} needs non-empty labels",
                    question_kind_tag(&q.kind))));
            }
            if q.labels.len() > 255 {
                return Err(Vela2Error::TooManyLabels(format!(
                    "batch question of kind {} supports at most 255 labels; got {}",
                    question_kind_tag(&q.kind), q.labels.len())));
            }
            Ok(q.labels.clone())
        }
    }
}

fn is_span_kind(k: &Vela2QuestionKind) -> bool {
    matches!(k, Vela2QuestionKind::Span)
}

// Full-batch assembly result.
//
// `opt_slices[i]` gives (start, len) for question i's labels within
// the model's flat `opt_logits` output.  For a Span question, len
// is 0 and the slice is not read.
//
// `ent_slices[i]` gives (start, len) for a Span question's label
// positions within the batch-wide `ent_index` (hence columns in
// span_logits).  For an opt-head question, len is 0.
//
// `global_words` + `word_char_ranges` are populated when any span
// question is present (otherwise empty and a dummy unit_index row
// is used); they describe the shared state field's words in the
// order unit_index was populated.
struct AssembledBatchInputs {
    input_ids:  Vec<i64>,
    attention:  Vec<i64>,
    q_index:    Vec<i64>,
    opt_index:  Vec<i64>,
    unit_index: Vec<i64>,
    ent_index:  Vec<i64>,
    num_opts:   u32,
    num_words:  u32,
    num_labels: u32,
    opt_slices: Vec<(usize, usize)>,
    ent_slices: Vec<(usize, usize)>,
    word_char_ranges: Vec<(u32, u32)>,
}

// One per-segment-field tokenized state.  A batch targeting a
// single `over` has one entry; a mixed-`over` batch has one per
// distinct target.
struct SegmentState {
    #[allow(dead_code)]
    over: String,                  // "request" / "answer" / "context"; kept for diagnostics
    seg_marker: u32,
    state_text: String,
    state_toks: Vec<u32>,
    /// Populated when any span question targets THIS segment.
    words: Vec<(usize, u32, u32)>,
    word_char_ranges: Vec<(u32, u32)>,
}

// Pre-tokenized batch context.  Produced ONCE per `batch()` call;
// the window loop re-slices each segment's `state_toks` without
// re-tokenizing.
struct BatchGlobalCtx {
    questions: Vec<Vela2BatchQuestion>,
    pieces:    Vec<BatchPieces>,
    segments:  Vec<SegmentState>,
    /// Per-question segment index into `segments`.
    question_segment_idx: Vec<usize>,
    any_span:  bool,
}

fn prepare_batch_global(
    tok: &TokenizerHandle,
    state: &Vela2State,
    questions: Vec<Vela2BatchQuestion>,
) -> Result<BatchGlobalCtx, Vela2Error> {
    // Build distinct-segment list in CALLER order of first use
    // (so a batch with [req, ans, req, ctx] gets segments
    // [req, ans, ctx]).  Each span question records the subset
    // of global words from its segment.
    let any_span = questions.iter().any(|q| is_span_kind(&q.kind));

    // First pass: discover distinct segments + whether each
    // segment needs word structure (set when ANY span question
    // targets that segment).
    let mut seg_order: Vec<String> = Vec::new();
    let mut seg_needs_words: Vec<bool> = Vec::new();
    let mut question_segment_idx: Vec<usize> = Vec::with_capacity(questions.len());
    for q in &questions {
        let is_span_q = is_span_kind(&q.kind);
        let idx = match seg_order.iter().position(|s| *s == q.over) {
            Some(i) => {
                if is_span_q { seg_needs_words[i] = true; }
                i
            }
            None => {
                seg_order.push(q.over.clone());
                seg_needs_words.push(is_span_q);
                seg_order.len() - 1
            }
        };
        question_segment_idx.push(idx);
    }

    // Second pass: tokenize each segment.
    let mut segments: Vec<SegmentState> = Vec::with_capacity(seg_order.len());
    for (over, needs_words) in seg_order.iter().zip(seg_needs_words.iter()) {
        let state_text = select_state_text(state, over).to_string();
        let seg_marker = seg_marker_for(over);
        let (state_toks, words, word_char_ranges) = if *needs_words {
            let (ids, offsets) = tokenize_with_offsets(tok, &state_text)?;
            let ws = tokens_to_words(&offsets);
            if ws.is_empty() {
                return Err(Vela2Error::InvalidInput(format!(
                    "span question targeting '{}' requires non-empty state text",
                    over)));
            }
            let b2c = byte_to_char_map(&state_text);
            let ranges: Vec<(u32, u32)> = ws.iter().map(|&(_, lo, hi)| {
                let s = b2c.get(lo as usize).copied().unwrap_or(0);
                let e = b2c.get(hi as usize).copied().unwrap_or(s);
                (s, e)
            }).collect();
            (ids, ws, ranges)
        } else {
            (tokenize_text(tok, &state_text)?, Vec::new(), Vec::new())
        };
        segments.push(SegmentState {
            over: over.clone(),
            seg_marker,
            state_text,
            state_toks,
            words,
            word_char_ranges,
        });
    }

    // Tokenize question + option pieces (no change from single-over).
    let mut pieces: Vec<BatchPieces> = Vec::with_capacity(questions.len());
    for q in &questions {
        let effective_labels = effective_labels_for(q)?;
        let qtoks = tokenize_text(tok, &q.instructions)?;
        let opt_toks: Vec<Vec<u32>> = effective_labels.iter()
            .map(|l| tokenize_text(tok, &opt_text(&l.key, &l.description)))
            .collect::<Result<_, _>>()?;
        pieces.push(BatchPieces { qtoks, opt_toks, effective_labels });
    }
    Ok(BatchGlobalCtx {
        questions, pieces, segments, question_segment_idx, any_span,
    })
}

// Compute how many state tokens fit in one batch window given the
// fixed per-question schema overhead.  For MULTI-segment batches,
// returns the budget for the SINGLE segment to window (the
// windowing path only engages when there's exactly one segment);
// for multi-segment, the caller checks whether the total state
// across all segments fits in a single window.
fn batch_state_tokens_budget(ctx: &BatchGlobalCtx) -> usize {
    // Fixed overhead = 1 BOS + Σ_i [1 Q + qtoks_i + Σ_j (1 marker +
    //   opt_toks_j)] + 1 SEP + 1 EOS + Σ_s (1 SEG) for each segment.
    let question_prefix: usize = ctx.pieces.iter().map(|p|
        1 + p.qtoks.len() + p.opt_toks.iter().map(|t| 1 + t.len()).sum::<usize>()
    ).sum();
    let seg_overhead = ctx.segments.len();
    MAX_SEQ_LEN.saturating_sub(question_prefix + 2 + seg_overhead + 1)
}

// Assemble one window of a batch.  For a MULTI-segment batch
// `state_slice_for_only_seg` is ignored and every segment sends
// its full tokens.  For a single-segment batch
// `state_slice_for_only_seg` is the (possibly windowed) subset
// of `ctx.segments[0].state_toks` to send this pass; `tok_lo` is
// its offset within the full segment tokens.
//
// Returns (assembled, unit_slices, per_question_segment_idx):
//
//   - unit_slices: per-question (start, len) into unit_index +
//     word_char_ranges for span-decoding bookkeeping.
//   - per_question_segment_idx: which segment each question
//     targets (so the decoder can resolve the right state_text).
fn assemble_batch_window(
    ctx: &BatchGlobalCtx,
    state_slice_for_only_seg: Option<&[u32]>,
    tok_lo_for_only_seg: usize,
) -> Result<(AssembledBatchInputs, Vec<(usize, usize)>, Vec<usize>), Vela2Error> {
    use super::schema::{QDef, Markers, MarkerKind, Segment, assemble_schema, SchemaError};
    let qs: Vec<QDef> = ctx.questions.iter()
        .zip(ctx.pieces.iter())
        .zip(ctx.question_segment_idx.iter())
        .map(|((q, p), &seg_idx)| QDef {
            qtoks: &p.qtoks,
            opt_toks: &p.opt_toks,
            marker: if is_span_kind(&q.kind) { MarkerKind::Ent } else { MarkerKind::Opt },
            segment_idx: seg_idx,
        })
        .collect();
    // Build Segments.  Single-segment path can take a slice +
    // tok_lo; multi-segment uses each segment's full state tokens
    // (windowing is disabled for multi-segment batches in this
    // phase — see batch_state_tokens_budget's seg_overhead term).
    let segs: Vec<Segment> = if ctx.segments.len() == 1 {
        let seg = &ctx.segments[0];
        let (slice, lo): (&[u32], usize) = match state_slice_for_only_seg {
            Some(s) => (s, tok_lo_for_only_seg),
            None    => (seg.state_toks.as_slice(), 0),
        };
        vec![Segment {
            seg_marker: seg.seg_marker,
            state_slice: slice,
            tok_lo: lo,
            global_words: &seg.words,
            global_word_char_ranges: &seg.word_char_ranges,
        }]
    } else {
        ctx.segments.iter().map(|seg| Segment {
            seg_marker: seg.seg_marker,
            state_slice: seg.state_toks.as_slice(),
            tok_lo: 0,
            global_words: &seg.words,
            global_word_char_ranges: &seg.word_char_ranges,
        }).collect()
    };
    let markers = Markers {
        bos: BOS_ID, eos: EOS_ID,
        q: MK_Q, o: MK_O, e: MK_E, sep_schema: MK_SEP_SCHEMA,
    };
    let a = assemble_schema(&qs, &segs, &markers, MAX_SEQ_LEN)
        .map_err(|e| match e {
            SchemaError::EmptySpanState =>
                Vela2Error::InvalidInput(
                    "span in batch requires non-empty state text to tag".into()),
            SchemaError::OverflowMaxSeq { seq_len, max_seq_len, num_questions, state_len } =>
                Vela2Error::InvalidInput(format!(
                    "batched sequence is {} tokens; Vela 2.0 ModernBERT caps at {} \
                     ({} questions + {}-token state; drop a question, shrink labels, \
                     or shorten state)",
                    seq_len, max_seq_len, num_questions, state_len)),
            SchemaError::InvalidSegmentIdx { question, segment_idx, num_segments } =>
                Vela2Error::InferenceFailed(format!(
                    "schema builder got question {} with segment_idx {} but only {} \
                     segments were prepared — bug in prepare_batch_global",
                    question, segment_idx, num_segments)),
        })?;
    Ok((AssembledBatchInputs {
        input_ids:  a.input_ids,
        attention:  a.attention,
        q_index:    a.q_index,
        opt_index:  a.opt_index,
        unit_index: a.unit_index,
        ent_index:  a.ent_index,
        num_opts:   a.num_opts_eff,
        num_words:  a.num_words_eff,
        num_labels: a.num_labels_eff,
        opt_slices: a.opt_slices,
        ent_slices: a.ent_slices,
        word_char_ranges: a.window_word_char_ranges,
    }, a.unit_slices, a.per_question_segment_idx))
}

// Returns (opt_logits, span_logits_opt).  Kept for diagnostic
// callers / future direct-use paths — the main `batch` impl now
// loops windows and inlines its own output pull.
#[allow(dead_code)]
fn run_batch_outputs(
    assembled: AssembledBatchInputs,
    num_questions: usize,
    want_span: bool,
) -> Result<(Vec<f32>, Option<Vec<f32>>, Vec<(usize, usize)>, Vec<(usize, usize)>, Vec<(u32, u32)>, usize), Vela2Error> {
    let opt_slices = assembled.opt_slices.clone();
    let ent_slices = assembled.ent_slices.clone();
    let word_char_ranges = assembled.word_char_ranges.clone();
    let num_global_words = assembled.num_words as usize;
    let outputs = run_vela2_outputs(
        assembled.input_ids,
        assembled.attention,
        assembled.q_index,
        assembled.opt_index,
        assembled.unit_index,
        assembled.ent_index,
        assembled.num_opts,
        assembled.num_words,
        assembled.num_labels,
    )?;
    let mut opt_logits: Option<Vec<f32>> = None;
    let mut span_logits: Option<Vec<f32>> = None;
    for NamedTensor { name, value } in outputs {
        if name == OUT_OPT_LOGITS {
            if let TensorData::Float32(v) = value.data { opt_logits = Some(v); }
        } else if name == OUT_SPAN_LOGITS && want_span {
            if let TensorData::Float32(v) = value.data { span_logits = Some(v); }
        }
    }
    let opt_logits = opt_logits.ok_or_else(||
        Vela2Error::InferenceFailed(format!(
            "'{}' output head missing or non-f32 in batched run", OUT_OPT_LOGITS)))?;
    let expected_opts = opt_slices.iter().map(|(_, l)| l).sum::<usize>();
    if opt_logits.len() < expected_opts {
        return Err(Vela2Error::InferenceFailed(format!(
            "batched opt_logits returned {} values; expected ≥ {} across {} questions",
            opt_logits.len(), expected_opts, num_questions)));
    }
    if want_span {
        let total_ents: usize = ent_slices.iter().map(|(_, l)| l).sum();
        let span = span_logits.ok_or_else(||
            Vela2Error::InferenceFailed(format!(
                "'{}' output head missing in batched span run", OUT_SPAN_LOGITS)))?;
        let expected_span = num_global_words * total_ents;
        if span.len() < expected_span {
            return Err(Vela2Error::InferenceFailed(format!(
                "batched span_logits returned {} values; expected ≥ {} \
                 ({} words × {} ents)",
                span.len(), expected_span, num_global_words, total_ents)));
        }
        span_logits = Some(span);
    }
    Ok((opt_logits, span_logits, opt_slices, ent_slices, word_char_ranges, num_global_words))
}

// Post-process a per-question opt-logits slice into the right
// Vela2BatchAnswer variant.
fn decode_batch_answer(
    q: &Vela2BatchQuestion,
    effective_labels: &[Vela2Label],
    logits_slice: &[f32],
    cal: &Calibration,
) -> Result<Vela2BatchAnswer, Vela2Error> {
    match q.kind {
        Vela2QuestionKind::Choice => {
            let t = q.temperature.unwrap_or(cal.choice_t);
            let scaled = apply_temperature(logits_slice, t);
            let probs = softmax(&scaled);
            let (best, _) = probs.iter().enumerate()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .unwrap();
            let mut sorted = probs.clone();
            sorted.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            Ok(Vela2BatchAnswer::Choice(Vela2ChoiceResult {
                choice: effective_labels[best].key.clone(),
                confidence: choice_confidence(&sorted),
                probabilities: effective_labels.iter().zip(probs.iter())
                    .map(|(l, p)| (l.key.clone(), *p)).collect(),
            }))
        }
        Vela2QuestionKind::Noul => {
            let t = q.temperature.unwrap_or(cal.noul_t);
            let scaled = apply_temperature(logits_slice, t);
            let probs = softmax(&scaled);
            Ok(Vela2BatchAnswer::Noul(probs[0]))
        }
        Vela2QuestionKind::Set => {
            let t = q.temperature.unwrap_or(cal.set_t);
            let scaled = apply_temperature(logits_slice, t);
            let probs: Vec<f32> = scaled.iter().map(|&l| sigmoid(l)).collect();
            let thr = q.threshold.unwrap_or(cal.set_thr);
            let selected: Vec<String> = effective_labels.iter().zip(probs.iter())
                .filter(|(_, p)| **p >= thr).map(|(l, _)| l.key.clone()).collect();
            Ok(Vela2BatchAnswer::Set(Vela2SetResult {
                selected,
                probabilities: effective_labels.iter().zip(probs.iter())
                    .map(|(l, p)| (l.key.clone(), *p)).collect(),
                threshold: thr,
            }))
        }
        Vela2QuestionKind::Score => {
            let t = q.temperature.unwrap_or(cal.score_t);
            let scaled = apply_temperature(logits_slice, t);
            let probs = softmax(&scaled);
            let n = probs.len() as f32;
            let expected: f32 = probs.iter().enumerate()
                .map(|(i, p)| (i as f32) * p).sum();
            let mean = expected;
            let var: f32 = probs.iter().enumerate()
                .map(|(i, p)| p * (i as f32 - mean).powi(2))
                .sum();
            let max_var = ((n - 1.0) * (n - 1.0)) / 4.0;
            let confidence = if max_var > 0.0 { 1.0 - (var / max_var).clamp(0.0, 1.0) } else { 1.0 };
            Ok(Vela2BatchAnswer::Score(Vela2ScoreResult {
                score: expected,
                confidence,
                legend: effective_labels.iter().map(|l| l.key.clone()).collect(),
                probabilities: effective_labels.iter().zip(probs.iter())
                    .map(|(l, p)| (l.key.clone(), *p)).collect(),
            }))
        }
        Vela2QuestionKind::Span => Err(Vela2Error::InvalidInput(
            "span questions are handled by decode_batch_span, not \
             decode_batch_answer".into())),
    }
}

// Decode ONE span question's answer from pre-averaged
// per-(global_word, label) probabilities.  `prob_sum` is flat
// `[num_global_words × total_ents]` where `prob_sum[w × total_ents
// + col]` is the sum of `sigmoid(logit / set_temp)` across the
// windows that saw global word `w`; `visit_count[w]` is the
// window count.  Cell probability = `prob_sum / visit_count` (0.0
// when visit_count is 0).  Threshold against caller or
// calibration default and collapse adjacent same-label runs.
// Decode ONE span question's answer from a per-QUESTION
// probability accumulator (`prob_sum[gi * num_q_labels + l]` where
// gi indexes into this question's segment's words).  Used by the
// multi-segment batch path where each span question has its own
// segment and so its own word space.
fn decode_span_from_question_probs(
    labels: &[Vela2Label],
    prob_sum: &[f32],
    visit_count: &[u32],
    num_q_labels: usize,
    num_seg_words: usize,
    word_char_ranges: &[(u32, u32)],
    state_text: &str,
    threshold: f32,
) -> Vec<Vela2Span> {
    let avg_prob = |w: usize, l: usize| -> f32 {
        if w >= visit_count.len() { return 0.0; }
        let c = visit_count[w];
        if c == 0 { 0.0 } else { prob_sum[w * num_q_labels + l] / c as f32 }
    };
    struct OpenRun { label_idx: usize, first_word: usize, prob_sum: f32, count: u32 }
    let mut spans: Vec<Vela2Span> = Vec::new();
    let mut open: Vec<Option<OpenRun>> = (0..num_q_labels).map(|_| None).collect();
    let close = |spans: &mut Vec<Vela2Span>,
                 labels: &[Vela2Label],
                 ranges: &[(u32, u32)],
                 state_text: &str,
                 run: &OpenRun,
                 last_word: usize| {
        let (start_char, _) = ranges[run.first_word];
        let (_, end_char)   = ranges[last_word];
        let label = labels[run.label_idx].key.clone();
        let text = slice_chars(state_text, start_char, end_char);
        let confidence = run.prob_sum / run.count as f32;
        spans.push(Vela2Span { label, start_char, end_char, text, confidence });
    };
    for w in 0..num_seg_words {
        for l in 0..num_q_labels {
            let p = avg_prob(w, l);
            if p >= threshold {
                match open[l].as_mut() {
                    Some(r) => { r.prob_sum += p; r.count += 1; }
                    None => open[l] = Some(OpenRun {
                        label_idx: l, first_word: w, prob_sum: p, count: 1,
                    }),
                }
            } else if let Some(r) = open[l].take() {
                close(&mut spans, labels, word_char_ranges, state_text, &r,
                      w.saturating_sub(1));
            }
        }
    }
    for l in 0..num_q_labels {
        if let Some(r) = open[l].take() {
            close(&mut spans, labels, word_char_ranges, state_text, &r,
                  num_seg_words - 1);
        }
    }
    spans.sort_by_key(|s| (s.start_char, s.end_char));
    spans
}

#[allow(dead_code)]
fn decode_batch_span_from_probs(
    labels: &[Vela2Label],
    prob_sum: &[f32],
    visit_count: &[u32],
    total_ents: usize,
    num_global_words: usize,
    ent_start: usize,
    ent_len: usize,
    word_char_ranges: &[(u32, u32)],
    state_text: &str,
    threshold: f32,
) -> Vec<Vela2Span> {
    let avg_prob = |w: usize, l_in_q: usize| -> f32 {
        let c = visit_count[w];
        if c == 0 { 0.0 }
        else { prob_sum[w * total_ents + (ent_start + l_in_q)] / c as f32 }
    };
    struct OpenRun { label_idx: usize, first_word: usize, prob_sum: f32, count: u32 }
    let mut spans: Vec<Vela2Span> = Vec::new();
    let mut open: Vec<Option<OpenRun>> = (0..ent_len).map(|_| None).collect();
    let close = |spans: &mut Vec<Vela2Span>,
                 labels: &[Vela2Label],
                 ranges: &[(u32, u32)],
                 state_text: &str,
                 run: &OpenRun,
                 last_word: usize| {
        let (start_char, _) = ranges[run.first_word];
        let (_, end_char)   = ranges[last_word];
        let label = labels[run.label_idx].key.clone();
        let text = slice_chars(state_text, start_char, end_char);
        let confidence = run.prob_sum / run.count as f32;
        spans.push(Vela2Span { label, start_char, end_char, text, confidence });
    };
    for w in 0..num_global_words {
        for l in 0..ent_len {
            let p = avg_prob(w, l);
            if p >= threshold {
                match open[l].as_mut() {
                    Some(r) => { r.prob_sum += p; r.count += 1; }
                    None => open[l] = Some(OpenRun {
                        label_idx: l, first_word: w, prob_sum: p, count: 1,
                    }),
                }
            } else if let Some(r) = open[l].take() {
                close(&mut spans, labels, word_char_ranges, state_text, &r,
                      w.saturating_sub(1));
            }
        }
    }
    for l in 0..ent_len {
        if let Some(r) = open[l].take() {
            close(&mut spans, labels, word_char_ranges, state_text, &r,
                  num_global_words - 1);
        }
    }
    spans.sort_by_key(|s| (s.start_char, s.end_char));
    spans
}

// Decode ONE span question's answer from the shared batched
// span_logits output.  `span` is flat row-major
// `[num_global_words × total_ents]` where columns are indexed by
// position in the batch-wide `ent_index`.  This question's columns
// are `[ent_start, ent_start + ent_len)`.
#[allow(dead_code)]
fn decode_batch_span(
    labels: &[Vela2Label],
    span: &[f32],
    total_ents: usize,
    num_global_words: usize,
    ent_start: usize,
    ent_len: usize,
    word_char_ranges: &[(u32, u32)],
    state_text: &str,
    span_temp: f32,
    threshold: f32,
) -> Result<Vec<Vela2Span>, Vela2Error> {
    if ent_len != labels.len() {
        return Err(Vela2Error::InferenceFailed(format!(
            "span question has {} labels but ent_slice len is {}",
            labels.len(), ent_len)));
    }
    let avg_prob = |w: usize, l_in_q: usize| -> f32 {
        let col = ent_start + l_in_q;
        sigmoid(span[w * total_ents + col] / span_temp)
    };

    struct OpenRun { label_idx: usize, first_word: usize, prob_sum: f32, count: u32 }
    let mut spans: Vec<Vela2Span> = Vec::new();
    let mut open: Vec<Option<OpenRun>> = (0..ent_len).map(|_| None).collect();
    let close = |spans: &mut Vec<Vela2Span>,
                 labels: &[Vela2Label],
                 ranges: &[(u32, u32)],
                 state_text: &str,
                 run: &OpenRun,
                 last_word: usize| {
        let (start_char, _) = ranges[run.first_word];
        let (_, end_char)   = ranges[last_word];
        let label = labels[run.label_idx].key.clone();
        let text = slice_chars(state_text, start_char, end_char);
        let confidence = run.prob_sum / run.count as f32;
        spans.push(Vela2Span { label, start_char, end_char, text, confidence });
    };
    for w in 0..num_global_words {
        for l in 0..ent_len {
            let p = avg_prob(w, l);
            if p >= threshold {
                match open[l].as_mut() {
                    Some(r) => { r.prob_sum += p; r.count += 1; }
                    None => open[l] = Some(OpenRun {
                        label_idx: l, first_word: w, prob_sum: p, count: 1,
                    }),
                }
            } else if let Some(r) = open[l].take() {
                close(&mut spans, labels, word_char_ranges, state_text, &r,
                      w.saturating_sub(1));
            }
        }
    }
    for l in 0..ent_len {
        if let Some(r) = open[l].take() {
            close(&mut spans, labels, word_char_ranges, state_text, &r,
                  num_global_words - 1);
        }
    }
    spans.sort_by_key(|s| (s.start_char, s.end_char));
    Ok(spans)
}

// Compute how many state tokens fit in one window given a fixed
// (q + options) prefix.  Used by the windowed opt-logits path to
// slice state_toks into max-sized chunks before passing them
// through `assemble_choice_from_tokens`.
fn state_tokens_budget(pieces: &ChoicePieces) -> usize {
    // Prefix fixed overhead per `assemble_choice_from_tokens`:
    //   BOS (1) + Q (1) + qtoks + Σ (O + opt_toks[i]) + SEP (1)
    //   + SEG (1) + EOS (1).
    let overhead = 5
        + pieces.qtoks.len()
        + pieces.opt_toks.iter().map(|t| 1 + t.len()).sum::<usize>();
    MAX_SEQ_LEN.saturating_sub(overhead)
}

// Run inference over possibly many windows of the state field,
// combine per-window opt_logits, and return the combined logits.
// `combiner` is Average for Choice/Noul/Score and MaxPool for Set.
fn run_opt_logits_windowed(
    tok: &TokenizerHandle,
    state: &Vela2State,
    instructions: &str,
    over: &str,
    labels: &[Vela2Label],
    combiner: super::windowing::LogitCombiner,
) -> Result<Vec<f32>, Vela2Error> {
    let pieces = tokenize_choice_pieces(tok, state, instructions, over, labels)?;
    let budget = state_tokens_budget(&pieces);
    if budget == 0 {
        return Err(Vela2Error::InvalidInput(format!(
            "schema prefix (Q + {} options) already fills the {}-token \
             budget with no room for state; shrink label descriptions or \
             drop options",
            labels.len(), MAX_SEQ_LEN)));
    }
    let windows = super::windowing::compute_windows(
        pieces.state_toks.len(), budget, WINDOW_OVERLAP);
    let mut per_window: Vec<Vec<f32>> = Vec::with_capacity(windows.len());
    for (s, e) in windows {
        let window_slice = &pieces.state_toks[s..e];
        let inputs = assemble_choice_from_tokens(&pieces, window_slice, over, labels.len())?;
        let logits = run_vela2_opt_logits(inputs)?;
        if logits.len() < labels.len() {
            return Err(Vela2Error::InferenceFailed(format!(
                "opt_logits returned {} values for {} labels in window [{}, {})",
                logits.len(), labels.len(), s, e)));
        }
        per_window.push(logits[..labels.len()].to_vec());
    }
    Ok(super::windowing::combine(&per_window, combiner))
}

fn softmax(xs: &[f32]) -> Vec<f32> {
    if xs.is_empty() {
        return Vec::new();
    }
    let m = xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let exps: Vec<f32> = xs.iter().map(|v| (v - m).exp()).collect();
    let s: f32 = exps.iter().sum();
    if s == 0.0 {
        return exps;
    }
    exps.into_iter().map(|v| v / s).collect()
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

struct Component;

// Confidence formula for Choice (Decision runtime convention):
// margin between top-two probabilities, in [0, 1].
fn choice_confidence(sorted_probs: &[f32]) -> f32 {
    if sorted_probs.len() < 2 { return sorted_probs.get(0).copied().unwrap_or(0.0); }
    sorted_probs[0] - sorted_probs[1]
}

impl Guest for Component {
    type BatchIter = Vela2BatchIter;

    fn batch_stream(
        state: Vela2State,
        questions: Vec<Vela2BatchQuestion>,
    ) -> Result<BatchIter, Vela2Error> {
        // Streaming semantics are decode-side: we eagerly run
        // the one forward pass (0.3B ModernBERT is sub-100ms)
        // and hand back an iterator over the already-computed
        // answers.  The caller gets latency hiding on the
        // post-processing side (walk + render per question)
        // without any extra wasi:io machinery.
        let answers = <Component as Guest>::batch(state, questions)?;
        Ok(BatchIter::new(Vela2BatchIter {
            answers: RefCell::new(answers.into_iter().collect()),
        }))
    }

    fn choice(
        state: Vela2State,
        instructions: String,
        over: String,
        labels: Vec<Vela2Label>,
        temperature: Option<f32>,
    ) -> Result<Vela2ChoiceResult, Vela2Error> {
        if labels.len() < 2 {
            return Err(Vela2Error::InvalidInput(
                "choice requires at least 2 labels".into()));
        }
        if labels.len() > 255 {
            return Err(Vela2Error::TooManyLabels(format!(
                "choice supports at most 255 labels; got {}", labels.len())));
        }
        let tok = load_tokenizer()?;
        let cal = load_calibration();
        let logits = run_opt_logits_windowed(
            &tok, &state, &instructions, &over, &labels,
            super::windowing::LogitCombiner::Average)?;
        let t = temperature.unwrap_or(cal.choice_t);
        let scaled = apply_temperature(&logits[..labels.len()], t);
        let probs = softmax(&scaled);
        let (best, _) = probs.iter().enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
            .unwrap();
        let mut sorted = probs.clone();
        sorted.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
        Ok(Vela2ChoiceResult {
            choice: labels[best].key.clone(),
            confidence: choice_confidence(&sorted),
            probabilities: labels.iter().zip(probs.iter())
                .map(|(l, p)| (l.key.clone(), *p)).collect(),
        })
    }

    fn noul(
        state: Vela2State,
        instructions: String,
        over: String,
        temperature: Option<f32>,
    ) -> Result<f32, Vela2Error> {
        // Noul is a two-option Choice over {true, false} (Vela2
        // vocabulary — "false" is index 0 since the Python reference
        // orders the criteria as "false": ..., "true": ... in dict
        // iteration order; we match by naming the labels explicitly).
        let yes_no = vec![
            Vela2Label { key: "true".into(),  description: "the condition holds".into() },
            Vela2Label { key: "false".into(), description: "the condition does not hold".into() },
        ];
        let tok = load_tokenizer()?;
        let cal = load_calibration();
        let logits = run_opt_logits_windowed(
            &tok, &state, &instructions, &over, &yes_no,
            super::windowing::LogitCombiner::Average)?;
        let t = temperature.unwrap_or(cal.noul_t);
        let scaled = apply_temperature(&logits[..2], t);
        let probs = softmax(&scaled);
        Ok(probs[0]) // P(true)
    }

    fn set(
        state: Vela2State,
        instructions: String,
        over: String,
        labels: Vec<Vela2Label>,
        threshold: Option<f32>,
        temperature: Option<f32>,
    ) -> Result<Vela2SetResult, Vela2Error> {
        if labels.is_empty() {
            return Err(Vela2Error::InvalidInput("set requires >= 1 label".into()));
        }
        if labels.len() > 255 {
            return Err(Vela2Error::TooManyLabels(format!(
                "set supports at most 255 labels; got {}", labels.len())));
        }
        let tok = load_tokenizer()?;
        let cal = load_calibration();
        let logits = run_opt_logits_windowed(
            &tok, &state, &instructions, &over, &labels,
            super::windowing::LogitCombiner::MaxPool)?;
        // Set uses independent per-label probabilities (sigmoid of
        // temperature-scaled logits); the caller-supplied threshold
        // wins over the calibration default.
        let t = temperature.unwrap_or(cal.set_t);
        let scaled = apply_temperature(&logits[..labels.len()], t);
        let probs: Vec<f32> = scaled.iter().map(|&l| sigmoid(l)).collect();
        let thr = threshold.unwrap_or(cal.set_thr);
        let selected: Vec<String> = labels.iter().zip(probs.iter())
            .filter(|(_, p)| **p >= thr).map(|(l, _)| l.key.clone()).collect();
        Ok(Vela2SetResult {
            selected,
            probabilities: labels.iter().zip(probs.iter())
                .map(|(l, p)| (l.key.clone(), *p)).collect(),
            threshold: thr,
        })
    }

    fn score(
        state: Vela2State,
        instructions: String,
        over: String,
        levels: Vec<String>,
        temperature: Option<f32>,
    ) -> Result<Vela2ScoreResult, Vela2Error> {
        if levels.len() < 2 || levels.len() > 10 {
            return Err(Vela2Error::InvalidInput(format!(
                "score requires 2..10 levels; got {}", levels.len())));
        }
        // Score shares Choice's schema (levels become options, no
        // descriptions since the level name is the entire semantic
        // content).
        let labels: Vec<Vela2Label> = levels.iter()
            .map(|lv| Vela2Label { key: lv.clone(), description: String::new() })
            .collect();
        let tok = load_tokenizer()?;
        let cal = load_calibration();
        let logits = run_opt_logits_windowed(
            &tok, &state, &instructions, &over, &labels,
            super::windowing::LogitCombiner::Average)?;
        let t = temperature.unwrap_or(cal.score_t);
        let scaled = apply_temperature(&logits[..levels.len()], t);
        let probs = softmax(&scaled);
        // Expected level: Σ i * p[i].
        let n = probs.len() as f32;
        let expected: f32 = probs.iter().enumerate()
            .map(|(i, p)| (i as f32) * p).sum();
        // confidence = 1 - normalized_variance.  Variance normalized
        // by its theoretical max (uniform-at-ends) = (n-1)²/4.
        let mean = expected;
        let var: f32 = probs.iter().enumerate()
            .map(|(i, p)| p * (i as f32 - mean).powi(2))
            .sum();
        let max_var = ((n - 1.0) * (n - 1.0)) / 4.0;
        let confidence = if max_var > 0.0 { 1.0 - (var / max_var).clamp(0.0, 1.0) } else { 1.0 };
        Ok(Vela2ScoreResult {
            score: expected,
            confidence,
            legend: levels.clone(),
            probabilities: levels.iter().zip(probs.iter())
                .map(|(l, p)| (l.clone(), *p)).collect(),
        })
    }

    fn batch(
        state: Vela2State,
        questions: Vec<Vela2BatchQuestion>,
    ) -> Result<Vec<Vela2BatchAnswer>, Vela2Error> {
        if questions.is_empty() {
            return Err(Vela2Error::InvalidInput(
                "batch requires at least one question".into()));
        }
        let tok = load_tokenizer()?;
        let cal = load_calibration();
        let ctx = prepare_batch_global(&tok, &state, questions)?;
        let n_q = ctx.questions.len();
        let any_span = ctx.any_span;
        let multi_segment = ctx.segments.len() > 1;

        // Windowing is only engaged when all questions share one
        // segment (single-over batches).  Multi-segment batches
        // either fit in one forward pass or return InvalidInput —
        // windowing the one of several segments is a Phase 2b.1
        // refinement.
        let budget = batch_state_tokens_budget(&ctx);
        if budget == 0 {
            return Err(Vela2Error::InvalidInput(format!(
                "batch schema prefix fills the {}-token budget — shrink labels, \
                 drop questions, or shorten them",
                MAX_SEQ_LEN)));
        }
        let windows: Vec<(usize, usize)> = if multi_segment {
            // Single window; the whole state across all segments
            // must fit.  OverflowMaxSeq from schema::assemble_schema
            // will surface the exact overflow if not.
            vec![(0, ctx.segments[0].state_toks.len())]
        } else {
            super::windowing::compute_windows(
                ctx.segments[0].state_toks.len(), budget, WINDOW_OVERLAP)
        };

        // Opt-head accumulators: one Vec per question (span
        // questions never read these but we keep the slot for
        // index parity).
        let mut opt_accum: Vec<Vec<Vec<f32>>> = (0..n_q).map(|_| Vec::new()).collect();

        // Span accumulators are now per-span-question (since
        // each span question may target a different segment with
        // its own global word structure).
        //
        //   span_prob_sum[q]: flat [seg.words.len() × seg.labels]
        //   visit_count[q]:   per global word in q's segment
        //
        // We size them per-question on first use.
        let mut span_prob_sum: Vec<Vec<f32>> = (0..n_q).map(|_| Vec::new()).collect();
        let mut span_visit_count: Vec<Vec<u32>> = (0..n_q).map(|_| Vec::new()).collect();
        let mut ent_slices_canon: Option<Vec<(usize, usize)>> = None;
        let mut unit_slices_canon: Option<Vec<(usize, usize)>> = None;
        let mut per_q_segment_idx: Vec<usize> = Vec::new();

        for (tok_lo, tok_hi) in windows {
            let (assembled, unit_slices, per_q_seg_idx) = if multi_segment {
                assemble_batch_window(&ctx, None, 0)?
            } else {
                let seg = &ctx.segments[0];
                let state_slice = &seg.state_toks[tok_lo..tok_hi];
                assemble_batch_window(&ctx, Some(state_slice), tok_lo)?
            };
            let opt_slices  = assembled.opt_slices.clone();
            let ent_slices  = assembled.ent_slices.clone();
            let outputs = run_vela2_outputs(
                assembled.input_ids, assembled.attention,
                assembled.q_index, assembled.opt_index,
                assembled.unit_index, assembled.ent_index,
                assembled.num_opts, assembled.num_words, assembled.num_labels,
            )?;
            let mut opt_logits_window: Option<Vec<f32>> = None;
            let mut span_logits_window: Option<Vec<f32>> = None;
            for NamedTensor { name, value } in outputs {
                if name == OUT_OPT_LOGITS {
                    if let TensorData::Float32(v) = value.data { opt_logits_window = Some(v); }
                } else if name == OUT_SPAN_LOGITS && any_span {
                    if let TensorData::Float32(v) = value.data { span_logits_window = Some(v); }
                }
            }
            let opt_logits = opt_logits_window.ok_or_else(||
                Vela2Error::InferenceFailed(
                    "window opt_logits missing".into()))?;
            for (q_idx, q) in ctx.questions.iter().enumerate() {
                if is_span_kind(&q.kind) { continue; }
                let (start, len) = opt_slices[q_idx];
                if start + len > opt_logits.len() {
                    return Err(Vela2Error::InferenceFailed(format!(
                        "window opt_logits truncated at question {}: slice ({}, {}) \
                         past len {}", q_idx, start, len, opt_logits.len())));
                }
                opt_accum[q_idx].push(opt_logits[start..start + len].to_vec());
            }
            if any_span {
                let span = span_logits_window.ok_or_else(||
                    Vela2Error::InferenceFailed(
                        "window span_logits missing".into()))?;
                if ent_slices_canon.is_none() {
                    ent_slices_canon = Some(ent_slices.clone());
                    unit_slices_canon = Some(unit_slices.clone());
                    per_q_segment_idx = per_q_seg_idx.clone();
                }
                let total_ents = assembled.num_labels as usize;
                // Fold each span question's window-local word
                // probabilities into THAT question's accumulator.
                for q_idx in 0..n_q {
                    if !is_span_kind(&ctx.questions[q_idx].kind) { continue; }
                    let (u_start, u_len) = unit_slices[q_idx];
                    if u_len == 0 { continue; }
                    let seg_idx = per_q_seg_idx[q_idx];
                    let num_seg_words = ctx.segments[seg_idx].words.len();
                    let (ent_start, _ent_len) = ent_slices[q_idx];
                    // Per-question temperature override; span
                    // reuses set-temperature as its calibration
                    // base (multi-label sigmoid).
                    let span_temp_base = ctx.questions[q_idx].temperature
                        .unwrap_or(cal.set_t);
                    let span_temp = if span_temp_base > 0.0 { span_temp_base } else { 1.0 };
                    // Size the per-question accumulators lazily.
                    if span_prob_sum[q_idx].is_empty() {
                        let num_q_labels = ctx.pieces[q_idx].opt_toks.len();
                        span_prob_sum[q_idx] = vec![0.0; num_seg_words * num_q_labels];
                        span_visit_count[q_idx] = vec![0; num_seg_words];
                    }
                    let num_q_labels = ctx.pieces[q_idx].opt_toks.len();
                    // The rows [u_start..u_start+u_len) in
                    // `unit_index` correspond to a subset of
                    // THIS question's segment's words.  Each row
                    // `r` maps to global_word_indices[r] in that
                    // segment.
                    //
                    // The schema module returned
                    // `global_word_indices` as a flat vector
                    // covering all segments' word rows in
                    // emission order; recover this question's
                    // slice by taking its unit_slice.
                    //
                    // Walk them and accumulate.
                    for row in 0..u_len {
                        let unit_pos = u_start + row;
                        if unit_pos >= (assembled.num_words as usize) { break; }
                        // Reconstruct global_word_index from the
                        // schema's output.  Easier: we know each
                        // row of unit_index points at a token
                        // position in the full ids; the mapping
                        // back to global_word_index is in the
                        // assembly's global_word_indices (which
                        // we don't carry on AssembledBatchInputs
                        // today).  Use ctx.segments[seg_idx].words
                        // and the window's tok-range directly:
                        // row R within this question's slice
                        // corresponds to the R-th word in
                        // seg.words that fell into this window.
                        //
                        // For multi-segment (where there's no
                        // windowing), the full set of each
                        // segment's words is emitted in order,
                        // so row R = global word R of this
                        // segment.
                        //
                        // For single-segment windowed path, row
                        // R maps to the R-th global word whose
                        // first subword fell into [tok_lo, tok_hi).
                        // We re-derive via seg.words filter.
                        let gi = if multi_segment {
                            row
                        } else {
                            // Filter seg.words by first_tok ∈
                            // [tok_lo, tok_hi).  Build the mapping
                            // on first use.
                            let seg = &ctx.segments[seg_idx];
                            let (lo, hi) = (tok_lo, tok_hi);
                            seg.words.iter().enumerate()
                                .filter(|(_, &(ft, _, _))| ft >= lo && ft < hi)
                                .map(|(idx, _)| idx)
                                .nth(row)
                                .unwrap_or(row)
                        };
                        span_visit_count[q_idx][gi] += 1;
                        for l in 0..num_q_labels {
                            let col = ent_start + l;
                            let span_row_pos = unit_pos * total_ents + col;
                            if span_row_pos < span.len() {
                                let logit = span[span_row_pos];
                                span_prob_sum[q_idx][gi * num_q_labels + l]
                                    += sigmoid(logit / span_temp);
                            }
                        }
                    }
                }
            }
        }

        // Decode per question.
        let mut answers: Vec<Vela2BatchAnswer> = Vec::with_capacity(n_q);
        let _ = ent_slices_canon;    // bookkeeping; per-q decoding uses pieces + segment directly
        let _ = unit_slices_canon;
        for (q_idx, (q, p)) in ctx.questions.iter().zip(ctx.pieces.iter()).enumerate() {
            if is_span_kind(&q.kind) {
                let seg_idx = if per_q_segment_idx.len() > q_idx {
                    per_q_segment_idx[q_idx]
                } else {
                    ctx.question_segment_idx[q_idx]
                };
                let seg = &ctx.segments[seg_idx];
                let num_q_labels = p.opt_toks.len();
                let num_seg_words = seg.words.len();
                let thr = q.threshold.unwrap_or(cal.set_thr);
                if span_prob_sum[q_idx].is_empty() {
                    // Zero windows contributed → no spans.
                    answers.push(Vela2BatchAnswer::Span(Vec::new()));
                    continue;
                }
                let answer = decode_span_from_question_probs(
                    &p.effective_labels, &span_prob_sum[q_idx], &span_visit_count[q_idx],
                    num_q_labels, num_seg_words,
                    &seg.word_char_ranges, &seg.state_text, thr);
                answers.push(Vela2BatchAnswer::Span(answer));
            } else {
                let combiner = match q.kind {
                    Vela2QuestionKind::Set => super::windowing::LogitCombiner::MaxPool,
                    _                      => super::windowing::LogitCombiner::Average,
                };
                let combined = super::windowing::combine(&opt_accum[q_idx], combiner);
                let ans = decode_batch_answer(q, &p.effective_labels, &combined, &cal)?;
                answers.push(ans);
            }
        }
        Ok(answers)
    }

    fn span(
        state: Vela2State,
        instructions: String,
        over: String,
        labels: Vec<Vela2Label>,
        threshold: Option<f32>,
        temperature: Option<f32>,
    ) -> Result<Vec<Vela2Span>, Vela2Error> {
        if labels.is_empty() {
            return Err(Vela2Error::InvalidInput("span requires >= 1 label".into()));
        }
        if labels.len() > 255 {
            return Err(Vela2Error::TooManyLabels(format!(
                "span supports at most 255 labels; got {}", labels.len())));
        }
        let tok = load_tokenizer()?;
        let cal = load_calibration();
        let ctx = prepare_span_global(&tok, &state, &instructions, &over, &labels)?;
        let num_global_words = ctx.words.len();
        let num_labels = labels.len();

        // Per-(global_word, label) probability sum + visit count,
        // flat row-major [num_global_words × num_labels].  Averaged
        // after all windows have run; words seen by >1 overlapping
        // window get a mean of their sigmoid probabilities.
        let mut prob_sum: Vec<f32> = vec![0.0; num_global_words * num_labels];
        let mut visit_count: Vec<u32> = vec![0; num_global_words];

        // Window budget: how many state tokens fit after fixed Span
        // prefix (BOS + Q + qtoks + Σ[E + label] + SEP + SEG + EOS).
        let overhead = 5
            + ctx.qtoks.len()
            + ctx.label_toks.iter().map(|t| 1 + t.len()).sum::<usize>();
        let budget = MAX_SEQ_LEN.saturating_sub(overhead);
        if budget == 0 {
            return Err(Vela2Error::InvalidInput(format!(
                "span schema prefix ({} tokens) already fills the {}-token \
                 budget; shrink label descriptions or question text",
                overhead, MAX_SEQ_LEN)));
        }
        let windows = super::windowing::compute_windows(
            ctx.state_toks.len(), budget, WINDOW_OVERLAP);

        let thr = threshold.unwrap_or(cal.set_thr);
        let t_base = temperature.unwrap_or(cal.set_t);
        let t = if t_base > 0.0 { t_base } else { 1.0 };

        for (tok_lo, tok_hi) in windows {
            // A window with zero global words has nothing to tag;
            // skip (compute_windows guarantees non-overlapping-only
            // for the empty-state edge case, which prepare_span
            // rejects upstream).
            let (inputs, global_word_indices) =
                assemble_span_window(&ctx, tok_lo, tok_hi, &over)?;
            if global_word_indices.is_empty() { continue; }
            let w_in_window = global_word_indices.len();
            let outputs = run_vela2_outputs(
                inputs.input_ids,
                inputs.attention,
                inputs.q_index,
                inputs.opt_index,
                inputs.unit_index,
                inputs.ent_index,
                inputs.num_opts as u32,
                w_in_window as u32,
                num_labels as u32,
            )?;
            let logits = pick_f32_output(outputs, OUT_SPAN_LOGITS)?;
            let expected = w_in_window * num_labels;
            if logits.len() < expected {
                return Err(Vela2Error::InferenceFailed(format!(
                    "span_logits returned {} values; expected {} ({}×{}) in \
                     window [{}, {})",
                    logits.len(), expected, w_in_window, num_labels, tok_lo, tok_hi)));
            }
            for (w_idx, &gi) in global_word_indices.iter().enumerate() {
                visit_count[gi] += 1;
                for l in 0..num_labels {
                    let p = sigmoid(logits[w_idx * num_labels + l] / t);
                    prob_sum[gi * num_labels + l] += p;
                }
            }
        }

        // Average per-global-word per-label probabilities across the
        // windows that saw each word.  A word untouched by any
        // window (shouldn't happen given coverage guarantees but
        // defend) stays at 0.0 and will never cross threshold.
        let avg_prob = |gi: usize, l: usize| -> f32 {
            let c = visit_count[gi];
            if c == 0 { 0.0 } else { prob_sum[gi * num_labels + l] / c as f32 }
        };

        struct OpenRun { label_idx: usize, first_word: usize, prob_sum: f32, count: u32 }
        let mut spans: Vec<Vela2Span> = Vec::new();
        let mut open: Vec<Option<OpenRun>> = (0..num_labels).map(|_| None).collect();
        let state_text = &ctx.state_text;
        let close = |spans: &mut Vec<Vela2Span>,
                     labels: &[Vela2Label],
                     ranges: &[(u32, u32)],
                     state_text: &str,
                     run: &OpenRun,
                     last_word: usize| {
            let (start_char, _) = ranges[run.first_word];
            let (_, end_char)   = ranges[last_word];
            let label = labels[run.label_idx].key.clone();
            let text = slice_chars(state_text, start_char, end_char);
            let confidence = run.prob_sum / run.count as f32;
            spans.push(Vela2Span { label, start_char, end_char, text, confidence });
        };

        for w in 0..num_global_words {
            for l in 0..num_labels {
                let p = avg_prob(w, l);
                if p >= thr {
                    match open[l].as_mut() {
                        Some(r) => { r.prob_sum += p; r.count += 1; }
                        None => open[l] = Some(OpenRun {
                            label_idx: l, first_word: w, prob_sum: p, count: 1,
                        }),
                    }
                } else if let Some(r) = open[l].take() {
                    close(&mut spans, &labels, &ctx.word_char_ranges,
                          state_text, &r, w.saturating_sub(1));
                }
            }
        }
        for l in 0..num_labels {
            if let Some(r) = open[l].take() {
                close(&mut spans, &labels, &ctx.word_char_ranges,
                      state_text, &r, num_global_words - 1);
            }
        }
        spans.sort_by_key(|s| (s.start_char, s.end_char));
        Ok(spans)
    }
}

// Character-indexed substring of `text` in [start, end) char positions.
// Avoids `text.chars().skip(..).take(..)` allocation + round-trip for
// the common ASCII case where char == byte.
fn slice_chars(text: &str, start_char: u32, end_char: u32) -> String {
    let mut out = String::new();
    for (i, ch) in text.chars().enumerate() {
        let i = i as u32;
        if i < start_char { continue; }
        if i >= end_char  { break; }
        out.push(ch);
    }
    out
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
} // mod component
