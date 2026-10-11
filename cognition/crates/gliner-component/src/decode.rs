//! GLiNER output-tensor decoding — TokenDecoder algorithm port.
//!
//! GLiNER's token-decoder ("UniEncoderTokenGLiNER") outputs a
//! 4-tensor `logits` of shape `[num_labels, batch, seq_len, 3]` where
//! the last dimension holds (start, end, inside) BIO-style logits per
//! (label, token position). The decoding algorithm — ported verbatim
//! from `gliner/decoding/decoder.py::TokenDecoder` — is:
//!
//!   1. Sigmoid + threshold each channel to get positions where
//!      start/end/inside scores exceed threshold. For each channel
//!      that's a list of (token_index, label_index) pairs.
//!   2. For every (start_position, class) x (end_position, class)
//!      pair where the classes match and end >= start:
//!        - Verify all inside scores for tokens in [start, end] on
//!          that class also exceed threshold.
//!        - Compute the span score as the MIN of the start-score,
//!          the end-score, and all inside scores.
//!        - Emit `Span { start=start_token, end=end_token, label, score }`.
//!   3. Greedy-NMS: sort candidates by score descending, keep only
//!      non-overlapping spans (has_overlapping check — a candidate
//!      overlaps a kept span iff their [start, end] token ranges
//!      intersect). Same-position same-label is treated as overlap
//!      unless multi_label=true; we hard-code multi_label=false to
//!      match the panel's default `predictEntities` shape.
//!   4. Sort survivors by `start` ascending; map token spans back to
//!      character spans in the caller's original text via the
//!      tokenizer's `encoding.offsets` field.
//!
//! Unit tests use synthetic logits so this file can be exercised
//! natively without any wasm or model bytes.
//!
//! # Tensor layout footnote
//!
//! The Python `TokenDecoder.decode` permutes the input as
//! `.permute(3, 0, 1, 2)` — with input `[num_labels, batch, seq, 3]`
//! this yields `[3, num_labels, batch, seq]`, split into
//! three tensors each `[num_labels, batch, seq]`. The Python then
//! iterates `for i, _ in enumerate(tokens)` and accesses
//! `scores_start[i]` — which slices along dim 0 (num_labels), NOT
//! batch. That looks wrong at first glance; in practice the code
//! path is exercised with `len(tokens) == 1` (single-sample
//! inference) so `i == 0` and the outer semantics still work. Our
//! panel is also single-sample (batch=1), so we take the same
//! interpretation: the outermost dim is effectively `num_labels`
//! after squeezing batch. See the wire-shape sanity check in
//! `decode_bio_spans` for the concrete assumption.

/// Character-offset entity span. Mirrors the WIT `entity-span` record
/// verbatim; a `From<Span> for bindings::EntitySpan` in `lib.rs` converts.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub label: String,
    pub score: f32,
}

/// Character-offset range for one token, as reported by the tokenizer's
/// `encoding.offsets` field. `start`/`end` are byte offsets in the
/// tokenized STRING (the GLiNER prompt), not the caller's raw text.
/// `lib.rs` converts to char offsets in the caller's text via a
/// prefix-length subtraction (`prompt_prefix_len`).
#[derive(Debug, Clone, Copy)]
pub struct TokenOffset {
    pub start: u32,
    pub end: u32,
}

/// Numeric-stable sigmoid.
#[inline]
fn sigmoid(x: f32) -> f32 {
    if x >= 0.0 {
        1.0 / (1.0 + (-x).exp())
    } else {
        let e = x.exp();
        e / (1.0 + e)
    }
}

/// A raw candidate span before greedy-NMS.
#[derive(Debug, Clone)]
struct Candidate {
    start_token: usize,
    end_token: usize,
    label_idx: usize,
    score: f32,
}

/// Two spans overlap iff their token ranges intersect (inclusive
/// endpoints). Same-position same-label is treated as overlap here
/// because we hard-code `multi_label = false` — the panel surface
/// doesn't request multi-label output. See `has_overlapping` in
/// `gliner/decoding/utils.py`.
#[inline]
fn overlaps(a_start: usize, a_end: usize, b_start: usize, b_end: usize) -> bool {
    !(a_start > b_end || b_start > a_end)
}

/// Decode the GLiNER token-BIO output tensor into typed character
/// spans.
///
/// # Wire shape (verify at build time)
///
/// `logits` is the flat `f32` payload of the `logits` output tensor.
/// We assume batch = 1 (the panel is single-sample) and that after
/// squeezing batch the layout is `[num_labels, seq_len, 3]` in
/// row-major order, so:
///
/// ```text
/// logits[(label_idx * seq_len + tok_idx) * 3 + channel]
/// ```
///
/// where channel 0 = start-logit, 1 = end-logit, 2 = inside-logit.
///
/// This matches Python `TokenDecoder.decode`'s permute + split
/// (`.permute(3, 0, 1, 2)` on a `[num_labels, batch, seq, 3]` input
/// yields `[3, num_labels, batch, seq]`, split along dim 0 into
/// three `[num_labels, batch, seq]` tensors; batch is always 1 in
/// our single-sample invocation).
///
/// If the browser produces manifestly wrong results (labels
/// scrambled, spans hitting label-block positions), the most likely
/// cause is a dim-order mismatch — inspect
/// `model_output.shape` from a Python `predict_entities` run
/// against the same input and adjust the indexing here.
///
/// # Text-mapping inputs
///
/// `token_offsets` — the tokenizer's `encoding.offsets`, one entry
/// per tokenized position. Byte offsets in the GLiNER prompt string.
///
/// `text_token_start` — the tokenizer position of the FIRST
/// text-side token (the token immediately after `<<SEP>>`). Tokens
/// before this index are prompt-vocabulary and are filtered out via
/// the `prompt_prefix_bytes` boundary in the final char-offset map.
///
/// `prompt_prefix_bytes` — byte length of the
/// `"<<ENT>>...<<SEP>>"` prefix in the prompt string, subtracted
/// from token offsets to recover offsets in the caller's original
/// text.
///
/// # Output
///
/// Sorted by `start` ascending; ties broken by `end` ascending, then
/// `score` descending. Overlapping spans resolved greedy-NMS.
#[allow(clippy::too_many_arguments)]
pub fn decode_bio_spans(
    logits: &[f32],
    num_labels: usize,
    seq_len: usize,
    token_offsets: &[TokenOffset],
    text_token_start: usize,
    prompt_prefix_bytes: u32,
    labels: &[String],
    threshold: f32,
) -> Vec<Span> {
    // Wire-shape sanity — mismatch means the ONNX output isn't what
    // we expect; return empty rather than slice into garbage.
    if logits.len() != num_labels * seq_len * 3 {
        return Vec::new();
    }
    if labels.len() != num_labels {
        return Vec::new();
    }
    if token_offsets.len() < seq_len {
        return Vec::new();
    }

    // Index into logits: for (label, position, channel).
    let ix = |label: usize, pos: usize, chan: usize| -> f32 {
        logits[(label * seq_len + pos) * 3 + chan]
    };

    // Stage 1: build (start, end, class) candidates.
    //
    // Python iterates start_idx × end_idx over ALL positions/classes
    // where each is above threshold. For each pair with matching
    // class and end >= start, validate the inside scores in between
    // then emit. We keep the same structure but iterate more
    // memory-locally (label-outer, position-inner) to reuse
    // sigmoid/threshold work.
    let mut candidates: Vec<Candidate> = Vec::new();

    for label_idx in 0..num_labels {
        // Pre-compute per-label starts + ends above threshold (raw
        // token positions; we filter to text-side later via the
        // prompt_prefix_bytes boundary check when mapping to
        // char offsets). Python does an all-positions sweep too.
        let mut starts: Vec<usize> = Vec::new();
        let mut ends: Vec<usize> = Vec::new();
        let mut inside_scores: Vec<f32> = Vec::with_capacity(seq_len);
        let mut start_scores: Vec<f32> = Vec::with_capacity(seq_len);
        let mut end_scores: Vec<f32> = Vec::with_capacity(seq_len);

        for pos in 0..seq_len {
            let s = sigmoid(ix(label_idx, pos, 0));
            let e = sigmoid(ix(label_idx, pos, 1));
            let i = sigmoid(ix(label_idx, pos, 2));
            if s > threshold {
                starts.push(pos);
            }
            if e > threshold {
                ends.push(pos);
            }
            start_scores.push(s);
            end_scores.push(e);
            inside_scores.push(i);
        }

        // Cartesian product of (start, end) for THIS label; matching
        // class is automatic since we're already inside label_idx.
        for &st in &starts {
            for &ed in &ends {
                if ed < st {
                    continue;
                }
                // All inside scores for [st, ed] must exceed threshold.
                let mut min_score = start_scores[st].min(end_scores[ed]);
                let mut inside_ok = true;
                for pos in st..=ed {
                    let inside = inside_scores[pos];
                    if inside < threshold {
                        inside_ok = false;
                        break;
                    }
                    if inside < min_score {
                        min_score = inside;
                    }
                }
                if !inside_ok {
                    continue;
                }
                candidates.push(Candidate {
                    start_token: st,
                    end_token: ed,
                    label_idx,
                    score: min_score,
                });
            }
        }
    }

    // Stage 2: greedy-NMS. Sort by score desc, keep non-overlapping.
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(core::cmp::Ordering::Equal)
    });

    let mut kept: Vec<Candidate> = Vec::with_capacity(candidates.len());
    for cand in candidates {
        let overlap_hit = kept.iter().any(|k| {
            overlaps(cand.start_token, cand.end_token, k.start_token, k.end_token)
        });
        if !overlap_hit {
            kept.push(cand);
        }
    }

    // Stage 3: map token spans → char spans via `token_offsets`,
    // subtract prompt_prefix_bytes, drop anything whose char range
    // starts before the caller's text (candidates that decoded to
    // positions inside the label block).
    let mut out: Vec<Span> = kept
        .into_iter()
        .filter_map(|c| {
            // Filter by text-side boundary — decode.rs used to skip via
            // text_token_start; TokenDecoder considers ALL positions so
            // we enforce the boundary at char-mapping time instead.
            if c.start_token < text_token_start {
                return None;
            }
            let start_off = token_offsets.get(c.start_token)?;
            let end_off = token_offsets.get(c.end_token)?;
            if start_off.start < prompt_prefix_bytes || end_off.end < prompt_prefix_bytes {
                return None;
            }
            Some(Span {
                start: start_off.start.saturating_sub(prompt_prefix_bytes),
                end: end_off.end.saturating_sub(prompt_prefix_bytes),
                label: labels[c.label_idx].clone(),
                score: c.score,
            })
        })
        .collect();

    out.sort_by(|a, b| {
        a.start.cmp(&b.start).then(a.end.cmp(&b.end)).then_with(|| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(core::cmp::Ordering::Equal)
        })
    });
    out
}

/// Decode the GLiNER span-classifier output tensor.
///
/// This is the OTHER shape GLiNER models produce — used by
/// `UniEncoderSpanGLiNER` variants (span_mode: markerV0 etc.), e.g.
/// `urchade/gliner_medium-v2.1` and `_small-v2.1`. Distinct from
/// `decode_bio_spans` which handles `UniEncoderTokenGLiNER`'s
/// BIO-tagging output.
///
/// # Wire shape
///
/// `logits` — flat `f32` payload of the model's output tensor,
/// interpreted as `[seq_len, max_span_width, num_classes]` in
/// row-major order after squeezing batch (which is 1). Each entry
/// is a raw logit for the span starting at `pos` with width
/// `width + 1` (span widths are 1-indexed in the model: width=0 →
/// 1-token span, width=K-1 → K-token span) labelled `class_idx`.
///
/// The Python source (`gliner/decoding/decoder.py::BaseSpanDecoder`)
/// applies `sigmoid` per entry, thresholds, and emits
/// `Span(start=pos, end=pos+width, ...)`. Overlaps resolved via
/// greedy-NMS shared with the token decoder.
/// A word in the original text with its inclusive-start / exclusive-
/// end BYTE offsets — mirror of `crate::words::Word`. Duplicated here
/// so this file's unit tests don't need to depend on the `words`
/// module and stay pure-data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WordOffset {
    pub start: u32,
    pub end: u32,
}

impl From<crate::words::Word> for WordOffset {
    fn from(w: crate::words::Word) -> Self {
        WordOffset { start: w.start, end: w.end }
    }
}

/// Decode a span-classifier model's output into character-offset spans.
///
/// Wire shape — matches the Python `UniEncoderSpanGLiNER` output
/// exactly (confirmed against `urchade/gliner_medium-v2.1`):
///
///   `logits` — flat `f32` payload, `[batch=1, num_words, max_span_width, num_classes]`
///   row-major. `logits[0, w, o, l]` is the raw logit for the span
///   starting at word `w` and ending at word `w+o` INCLUSIVE, labelled
///   with `labels[l]`.
///
/// `words` — the same `WordsSplitter` output the caller used to build
/// `words_mask`/`span_idx`. `words[k]` gives the byte range in the
/// caller's original text for word `k`; those are the char offsets
/// this function returns unchanged (span_start = words[w].start,
/// span_end = words[w+o].end).
///
/// Post-processing = sigmoid + threshold + greedy-NMS by descending
/// score, shared with the token-BIO decoder above. Overlap is now
/// defined in word space rather than token space, matching Python.
pub fn decode_span_classifier_words(
    logits: &[f32],
    num_words: usize,
    max_span_width: usize,
    num_classes: usize,
    words: &[WordOffset],
    labels: &[String],
    threshold: f32,
) -> Vec<Span> {
    if logits.len() != num_words * max_span_width * num_classes {
        return Vec::new();
    }
    if labels.len() != num_classes {
        return Vec::new();
    }
    if words.len() < num_words {
        return Vec::new();
    }

    let ix = |w: usize, o: usize, c: usize| -> f32 {
        logits[(w * max_span_width + o) * num_classes + c]
    };

    let mut candidates: Vec<Candidate> = Vec::new();
    for w in 0..num_words {
        for o in 0..max_span_width {
            let end_word = w + o;
            if end_word >= num_words {
                break;
            }
            for c in 0..num_classes {
                let score = sigmoid(ix(w, o, c));
                if score >= threshold {
                    candidates.push(Candidate {
                        start_token: w,
                        end_token: end_word,
                        label_idx: c,
                        score,
                    });
                }
            }
        }
    }

    // Greedy-NMS in WORD space (overlap defined by inclusive word ranges).
    candidates.sort_by(|a, b| {
        b.score.partial_cmp(&a.score).unwrap_or(core::cmp::Ordering::Equal)
    });
    let mut kept: Vec<Candidate> = Vec::with_capacity(candidates.len());
    for cand in candidates {
        let overlap_hit = kept.iter().any(|k| {
            overlaps(cand.start_token, cand.end_token, k.start_token, k.end_token)
        });
        if !overlap_hit {
            kept.push(cand);
        }
    }

    // Word indices → byte offsets in the caller's original text.
    let mut out: Vec<Span> = kept
        .into_iter()
        .map(|c| Span {
            start: words[c.start_token].start,
            end: words[c.end_token].end,
            label: labels[c.label_idx].clone(),
            score: c.score,
        })
        .collect();

    out.sort_by(|a, b| {
        a.start.cmp(&b.start).then(a.end.cmp(&b.end)).then_with(|| {
            b.score.partial_cmp(&a.score).unwrap_or(core::cmp::Ordering::Equal)
        })
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lbls(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn off(pairs: &[(u32, u32)]) -> Vec<TokenOffset> {
        pairs.iter().map(|(s, e)| TokenOffset { start: *s, end: *e }).collect()
    }

    /// Build a logits array of shape [num_labels, seq_len, 3] with
    /// all values at `bg` (background), then set (label, pos, channel)
    /// entries per `overrides`.
    fn build_logits(
        num_labels: usize,
        seq_len: usize,
        bg: f32,
        overrides: &[(usize, usize, usize, f32)],
    ) -> Vec<f32> {
        let mut v = vec![bg; num_labels * seq_len * 3];
        for (label, pos, chan, val) in overrides {
            v[(*label * seq_len + *pos) * 3 + *chan] = *val;
        }
        v
    }

    #[test]
    fn sigmoid_extremes() {
        assert!((sigmoid(0.0) - 0.5).abs() < 1e-6);
        assert!(sigmoid(100.0) > 0.999);
        assert!(sigmoid(-100.0) < 0.001);
    }

    #[test]
    fn empty_when_all_below_threshold() {
        // 1 label × 3 tokens: bg = -10 (sigmoid → ~0.0), threshold 0.5.
        let logits = build_logits(1, 3, -10.0, &[]);
        let spans = decode_bio_spans(
            &logits,
            1,
            3,
            &off(&[(0, 4), (5, 9), (10, 14)]),
            0,
            0,
            &lbls(&["person"]),
            0.5,
        );
        assert!(spans.is_empty());
    }

    #[test]
    fn decodes_single_token_span() {
        // 1 label × 1 token: start=high, end=high, inside=high.
        let logits = build_logits(
            1, 1, -10.0,
            &[
                (0, 0, 0, 5.0), // start(label=0, pos=0)
                (0, 0, 1, 5.0), // end
                (0, 0, 2, 5.0), // inside
            ],
        );
        let spans = decode_bio_spans(
            &logits,
            1,
            1,
            &off(&[(0, 4)]),
            0,
            0,
            &lbls(&["person"]),
            0.5,
        );
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[0].end, 4);
        assert_eq!(spans[0].label, "person");
        assert!(spans[0].score > 0.99);
    }

    #[test]
    fn decodes_multi_token_span_when_inside_high() {
        // 1 label × 4 tokens: start@0, end@3, inside high on all 4.
        let logits = build_logits(
            1, 4, -10.0,
            &[
                (0, 0, 0, 5.0), // start@0
                (0, 3, 1, 5.0), // end@3
                (0, 0, 2, 5.0), // inside@0..=3
                (0, 1, 2, 5.0),
                (0, 2, 2, 5.0),
                (0, 3, 2, 5.0),
            ],
        );
        let spans = decode_bio_spans(
            &logits,
            1,
            4,
            &off(&[(0, 4), (5, 9), (10, 14), (15, 19)]),
            0,
            0,
            &lbls(&["thing"]),
            0.5,
        );
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[0].end, 19);
    }

    #[test]
    fn rejects_span_when_middle_inside_below_threshold() {
        // start@0, end@3 both high, but inside@2 below threshold →
        // span rejected.
        let logits = build_logits(
            1, 4, -10.0,
            &[
                (0, 0, 0, 5.0),
                (0, 3, 1, 5.0),
                (0, 0, 2, 5.0),
                (0, 1, 2, 5.0),
                // pos 2 inside stays at bg = -10 (well below)
                (0, 3, 2, 5.0),
            ],
        );
        let spans = decode_bio_spans(
            &logits,
            1,
            4,
            &off(&[(0, 4), (5, 9), (10, 14), (15, 19)]),
            0,
            0,
            &lbls(&["thing"]),
            0.5,
        );
        assert!(spans.is_empty(), "expected empty (inside@2 below threshold), got {spans:?}");
    }

    #[test]
    fn score_is_min_of_start_end_inside() {
        // start@0=8.0, end@1=3.0 (lower), inside@0=5.0, inside@1=6.0.
        // Sigmoid: 0.9997, 0.9526, 0.9933, 0.9975.
        // Min = 0.9526 (end score).
        let logits = build_logits(
            1, 2, -10.0,
            &[
                (0, 0, 0, 8.0),
                (0, 1, 1, 3.0),
                (0, 0, 2, 5.0),
                (0, 1, 2, 6.0),
            ],
        );
        let spans = decode_bio_spans(
            &logits, 1, 2,
            &off(&[(0, 4), (5, 9)]),
            0, 0,
            &lbls(&["thing"]),
            0.5,
        );
        assert_eq!(spans.len(), 1);
        assert!((spans[0].score - 0.9526).abs() < 0.01, "score={}", spans[0].score);
    }

    #[test]
    fn nms_keeps_higher_score_when_overlapping() {
        // 2 labels × 2 tokens. Both labels emit a full-range span
        // [0, 1] — overlap. Label 0's max span score is 0.99, label
        // 1's is 0.95. NMS keeps label 0.
        let logits = build_logits(
            2, 2, -10.0,
            &[
                // Label 0: start@0=5, end@1=5, inside@0=5, inside@1=5 → score ~0.99
                (0, 0, 0, 5.0),
                (0, 1, 1, 5.0),
                (0, 0, 2, 5.0),
                (0, 1, 2, 5.0),
                // Label 1: same shape but weaker (min score ~ sigmoid(3) ~ 0.95)
                (1, 0, 0, 3.0),
                (1, 1, 1, 3.0),
                (1, 0, 2, 3.0),
                (1, 1, 2, 3.0),
            ],
        );
        let spans = decode_bio_spans(
            &logits, 2, 2,
            &off(&[(0, 4), (5, 9)]),
            0, 0,
            &lbls(&["A", "B"]),
            0.5,
        );
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].label, "A");
    }

    #[test]
    fn nms_allows_non_overlapping_spans() {
        // 1 label × 4 tokens. Two disjoint spans: [0,0] and [3,3].
        let logits = build_logits(
            1, 4, -10.0,
            &[
                // span 1: [0,0]
                (0, 0, 0, 5.0),
                (0, 0, 1, 5.0),
                (0, 0, 2, 5.0),
                // span 2: [3,3]
                (0, 3, 0, 5.0),
                (0, 3, 1, 5.0),
                (0, 3, 2, 5.0),
            ],
        );
        let spans = decode_bio_spans(
            &logits, 1, 4,
            &off(&[(0, 4), (5, 9), (10, 14), (15, 19)]),
            0, 0,
            &lbls(&["thing"]),
            0.5,
        );
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].start, 0);  // sorted by start ascending
        assert_eq!(spans[0].end, 4);
        assert_eq!(spans[1].start, 15);
        assert_eq!(spans[1].end, 19);
    }

    #[test]
    fn char_offsets_are_prefix_relative() {
        // Token at bytes 30..40 in the prompt, prefix = 25 →
        // char range 5..15 in the caller's text.
        let logits = build_logits(
            1, 1, -10.0,
            &[(0, 0, 0, 5.0), (0, 0, 1, 5.0), (0, 0, 2, 5.0)],
        );
        let spans = decode_bio_spans(
            &logits, 1, 1,
            &off(&[(30, 40)]),
            0, 25,
            &lbls(&["person"]),
            0.5,
        );
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start, 5);
        assert_eq!(spans[0].end, 15);
    }

    #[test]
    fn filters_out_spans_inside_prompt_prefix() {
        // Token at bytes 5..15 in the prompt, prefix = 20. Both
        // start and end are inside the label block → span dropped.
        let logits = build_logits(
            1, 1, -10.0,
            &[(0, 0, 0, 5.0), (0, 0, 1, 5.0), (0, 0, 2, 5.0)],
        );
        let spans = decode_bio_spans(
            &logits, 1, 1,
            &off(&[(5, 15)]),
            0, 20,
            &lbls(&["person"]),
            0.5,
        );
        assert!(spans.is_empty());
    }

    #[test]
    fn text_token_start_skips_label_block_tokens() {
        // 1 label × 2 tokens, both emit valid spans, but
        // text_token_start = 1 means token 0 is inside the label
        // block and must be dropped.
        let logits = build_logits(
            1, 2, -10.0,
            &[
                (0, 0, 0, 5.0),
                (0, 0, 1, 5.0),
                (0, 0, 2, 5.0),
                (0, 1, 0, 5.0),
                (0, 1, 1, 5.0),
                (0, 1, 2, 5.0),
            ],
        );
        let spans = decode_bio_spans(
            &logits, 1, 2,
            &off(&[(0, 4), (5, 9)]),
            /* text_token_start */ 1,
            0,
            &lbls(&["thing"]),
            0.5,
        );
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start, 5);
    }

    #[test]
    fn wire_shape_mismatch_returns_empty() {
        // 5 entries but 1*1*3 = 3 expected → empty (not a panic).
        let logits = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        let spans = decode_bio_spans(
            &logits, 1, 1,
            &off(&[(0, 4)]),
            0, 0,
            &lbls(&["thing"]),
            0.5,
        );
        assert!(spans.is_empty());
    }

    #[test]
    fn labels_num_labels_mismatch_returns_empty() {
        let logits = build_logits(2, 1, -10.0, &[]);
        let spans = decode_bio_spans(
            &logits, 2, 1,
            &off(&[(0, 4)]),
            0, 0,
            &lbls(&["only-one"]),  // 1 label but num_labels=2
            0.5,
        );
        assert!(spans.is_empty());
    }

    #[test]
    fn end_before_start_never_matches() {
        // start@2 high, end@0 high — should never pair since end < start.
        let logits = build_logits(
            1, 3, -10.0,
            &[
                (0, 2, 0, 5.0), // start@2
                (0, 0, 1, 5.0), // end@0
                (0, 0, 2, 5.0), // inside...
                (0, 1, 2, 5.0),
                (0, 2, 2, 5.0),
            ],
        );
        let spans = decode_bio_spans(
            &logits, 1, 3,
            &off(&[(0, 4), (5, 9), (10, 14)]),
            0, 0,
            &lbls(&["thing"]),
            0.5,
        );
        assert!(spans.is_empty());
    }

    #[test]
    fn multiple_labels_multiple_spans() {
        // 2 labels × 4 tokens. Label 0 emits [0,0] (single-token
        // person "Alice"); label 1 emits [2,3] (2-token organization).
        // Non-overlapping → both survive.
        let logits = build_logits(
            2, 4, -10.0,
            &[
                (0, 0, 0, 5.0),
                (0, 0, 1, 5.0),
                (0, 0, 2, 5.0),
                (1, 2, 0, 5.0),
                (1, 3, 1, 5.0),
                (1, 2, 2, 5.0),
                (1, 3, 2, 5.0),
            ],
        );
        let spans = decode_bio_spans(
            &logits, 2, 4,
            &off(&[(0, 5), (6, 11), (12, 15), (16, 22)]),
            0, 0,
            &lbls(&["person", "organization"]),
            0.5,
        );
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].label, "person");
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[0].end, 5);
        assert_eq!(spans[1].label, "organization");
        assert_eq!(spans[1].start, 12);
        assert_eq!(spans[1].end, 22);
    }
}
