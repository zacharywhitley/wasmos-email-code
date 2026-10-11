// Pure Vela 2.0 schema assembly, native-testable.  The wasm
// component gates on `#[cfg(target_family = "wasm")]` so
// wit-bindgen-generated extern references stay out of the native
// linker; this module speaks only in plain Rust types so
// `cargo test` can exercise the schema-building math directly.
//
// Mirrors `assemble_batch_window` in `lib.rs::mod component`:
// the component-side wrapper translates wit-bindgen records into
// the inputs here and calls [`assemble_schema`].
//
// Supports multi-segment state: a batch where questions target
// different state fields (request / context / answer) emits one
// SEG marker + state block per DISTINCT target, in a stable
// canonical order (first-use).  Each question's `q_index` pool
// range points at its own segment; span questions' `unit_index`
// rows reference positions within their target segment's tokens.

/// Question "family" the schema builder cares about — opt-head
/// (choice/noul/set/score) use `[O]` markers, span uses `[E]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerKind {
    Opt,
    Ent,
}

/// Per-question tokenized pieces plus which marker family it uses
/// and which segment (= which state field) it pools over.
pub struct QDef<'a> {
    pub qtoks:    &'a [u32],
    /// One label per entry.  For noul the caller passes the
    /// yes/no pair; for score the caller passes the levels.
    pub opt_toks: &'a [Vec<u32>],
    pub marker:   MarkerKind,
    /// Index into the `segments` slice this question's pool
    /// pointer should land on.  Must be `< segments.len()`.
    pub segment_idx: usize,
}

/// One state-field segment that follows SEP_SCHEMA in the
/// assembled sequence.  A batch targeting a single field has one
/// segment; a batch mixing requests + contexts has two; etc.
///
/// `tok_lo` is the offset of `state_slice[0]` inside the segment's
/// GLOBAL token stream (0 when the segment is not windowed) —
/// used to filter the segment's `global_words` down to the subset
/// whose first subword falls in `[tok_lo, tok_lo + state_slice.len())`.
pub struct Segment<'a> {
    pub seg_marker: u32,
    pub state_slice: &'a [u32],
    pub tok_lo: usize,
    /// Per-GLOBAL-word (first_tok_in_segment, byte_lo, byte_hi).
    /// Empty when no span question targets this segment.
    pub global_words: &'a [(usize, u32, u32)],
    /// Character ranges parallel to `global_words`.
    pub global_word_char_ranges: &'a [(u32, u32)],
}

/// Vela 2.0 marker-id configuration.  All fields come from the
/// model's `config.json["marker_ids"]`.
#[derive(Clone, Copy, Debug)]
pub struct Markers {
    pub bos: u32,
    pub eos: u32,
    pub q:   u32,
    pub o:   u32,
    pub e:   u32,
    pub sep_schema: u32,
}

/// Result of `assemble_schema` — the full set of model inputs
/// plus the bookkeeping the decoder needs to slice outputs by
/// question.
#[derive(Debug)]
pub struct Assembly {
    pub input_ids:  Vec<i64>,
    pub attention:  Vec<i64>,
    pub q_index:    Vec<i64>,
    pub opt_index:  Vec<i64>,
    pub unit_index: Vec<i64>,
    pub ent_index:  Vec<i64>,
    pub opt_slices: Vec<(usize, usize)>,
    pub ent_slices: Vec<(usize, usize)>,
    /// Per-question (start, len) into `unit_index` /
    /// `window_word_char_ranges`.  Non-span questions get
    /// `(_, 0)` and are not read.  Span questions' decoder
    /// reads `[start..start+len]`.
    pub unit_slices: Vec<(usize, usize)>,
    pub num_opts_eff:   u32,
    pub num_words_eff:  u32,
    pub num_labels_eff: u32,
    /// Window-local word slot → global word index inside the
    /// SPECIFIC segment it came from.  Length matches
    /// `unit_index.len() / 2` when any span question is present
    /// (minus the dummy-row case where it's 0 and unit_index is a
    /// single [0, 0] row).
    pub global_word_indices: Vec<usize>,
    /// Character ranges of this window's words, concatenated per
    /// segment in segment order, parallel to `global_word_indices`.
    pub window_word_char_ranges: Vec<(u32, u32)>,
    /// Per-question segment index — the decoder consults this to
    /// find which segment's state_text the span question's
    /// character ranges refer to.
    pub per_question_segment_idx: Vec<usize>,
}

/// Error variant local to the schema module.  The component-side
/// wrapper translates these into `Vela2Error::InvalidInput` /
/// `::InferenceFailed` so the wasm boundary surface stays stable.
#[derive(Debug, PartialEq, Eq)]
pub enum SchemaError {
    EmptySpanState,
    OverflowMaxSeq {
        seq_len: usize,
        max_seq_len: usize,
        num_questions: usize,
        state_len: usize,
    },
    InvalidSegmentIdx { question: usize, segment_idx: usize, num_segments: usize },
}

/// Build the ONNX inputs for ONE window of a multi-question
/// batched Vela 2.0 request.
///
/// `qs` carries each question's tokenized Q + options in caller
/// order; each `QDef.segment_idx` names the segment that question
/// pools over.  `segments` carries one entry per DISTINCT target
/// state field, in canonical order.
///
/// Rules enforced:
/// * Any span question whose segment has empty state → `EmptySpanState`.
/// * Seq-len past `max_seq_len` → `OverflowMaxSeq`.
/// * All-span batch gets a dummy `opt_index` row to satisfy the
///   model's shape; all-opt-head batch gets a dummy `ent_index`
///   row.
pub fn assemble_schema(
    qs: &[QDef<'_>],
    segments: &[Segment<'_>],
    markers: &Markers,
    max_seq_len: usize,
) -> Result<Assembly, SchemaError> {
    for (qi, q) in qs.iter().enumerate() {
        if q.segment_idx >= segments.len() {
            return Err(SchemaError::InvalidSegmentIdx {
                question: qi, segment_idx: q.segment_idx, num_segments: segments.len(),
            });
        }
    }
    let any_span = qs.iter().any(|q| matches!(q.marker, MarkerKind::Ent));
    if any_span {
        // Every span question must target a segment with real words.
        for q in qs {
            if matches!(q.marker, MarkerKind::Ent)
                && segments[q.segment_idx].global_words.is_empty()
            {
                return Err(SchemaError::EmptySpanState);
            }
        }
    }

    let total_prefix_est: usize = qs.iter().map(|q|
        1 + q.qtoks.len() + q.opt_toks.iter().map(|t| 1 + t.len()).sum::<usize>()
    ).sum();
    let total_state_est: usize = segments.iter().map(|s| 1 + s.state_slice.len()).sum();
    let mut ids: Vec<u32> = Vec::with_capacity(
        1 + total_prefix_est + 1 + total_state_est + 1);
    ids.push(markers.bos);

    let mut q_index:   Vec<i64> = Vec::with_capacity(qs.len() * 4);
    let mut opt_index: Vec<i64> = Vec::new();
    let mut ent_index: Vec<i64> = Vec::new();
    let mut opt_slices: Vec<(usize, usize)> = Vec::with_capacity(qs.len());
    let mut ent_slices: Vec<(usize, usize)> = Vec::with_capacity(qs.len());
    let mut per_question_segment_idx: Vec<usize> = Vec::with_capacity(qs.len());
    let mut running_opts: usize = 0;
    let mut running_ents: usize = 0;

    for (q_idx, q) in qs.iter().enumerate() {
        let q_pos = ids.len() as i64;
        ids.push(markers.q);
        ids.extend_from_slice(q.qtoks);
        let use_e_marker = matches!(q.marker, MarkerKind::Ent);
        let slice_start_opt = running_opts;
        let slice_start_ent = running_ents;
        for t in q.opt_toks {
            let pos = ids.len() as i64;
            if use_e_marker {
                ids.push(markers.e);
                ids.extend_from_slice(t);
                ent_index.push(0);
                ent_index.push(pos);
                running_ents += 1;
            } else {
                ids.push(markers.o);
                ids.extend_from_slice(t);
                opt_index.push(0);
                opt_index.push(pos);
                opt_index.push(q_idx as i64);
                running_opts += 1;
            }
        }
        if use_e_marker {
            opt_slices.push((slice_start_opt, 0));
            ent_slices.push((slice_start_ent, q.opt_toks.len()));
        } else {
            opt_slices.push((slice_start_opt, q.opt_toks.len()));
            ent_slices.push((slice_start_ent, 0));
        }
        per_question_segment_idx.push(q.segment_idx);
        q_index.push(0);
        q_index.push(q_pos);
        q_index.push(0); // pool_start placeholder
        q_index.push(0); // pool_end   placeholder
    }

    ids.push(markers.sep_schema);
    // Emit each segment in order.  Remember where each segment's
    // SEG marker + state start, so q_index can be back-filled.
    let mut seg_seg_marker_pos: Vec<i64> = Vec::with_capacity(segments.len());
    let mut seg_state_start_in_full: Vec<usize> = Vec::with_capacity(segments.len());
    let mut seg_state_end: Vec<i64> = Vec::with_capacity(segments.len());
    for seg in segments {
        let seg_pos = ids.len() as i64;
        ids.push(seg.seg_marker);
        let state_start = ids.len();
        ids.extend_from_slice(seg.state_slice);
        let state_end = ids.len() as i64;
        seg_seg_marker_pos.push(seg_pos);
        seg_state_start_in_full.push(state_start);
        seg_state_end.push(state_end);
    }
    ids.push(markers.eos);

    // Back-fill (pool_start, pool_end) per question.  pool_start
    // is the SEG marker position for the question's segment;
    // pool_end is the position right after that segment's state
    // ends (so [pool_start, pool_end) covers SEG + state_toks).
    for (q_idx, q) in qs.iter().enumerate() {
        q_index[q_idx * 4 + 2] = seg_seg_marker_pos[q.segment_idx];
        q_index[q_idx * 4 + 3] = seg_state_end[q.segment_idx];
    }

    // Build unit_index + window_word_char_ranges by walking
    // segments in order.  Each span question gets a (unit_slice_start,
    // len) range covering just the words from ITS segment that fall
    // into this window.
    //
    // Within one segment, every span question targeting it sees
    // the SAME word rows; dedup by emitting each segment's words
    // once but giving each targeting question a slice of equal
    // range.
    let mut unit_index: Vec<i64> = Vec::new();
    let mut window_word_char_ranges: Vec<(u32, u32)> = Vec::new();
    let mut global_word_indices: Vec<usize> = Vec::new();
    let mut unit_slices_scratch: Vec<Option<(usize, usize)>> =
        (0..qs.len()).map(|_| None).collect();

    for (seg_idx, seg) in segments.iter().enumerate() {
        // Does any span question target THIS segment?
        let any_span_this_seg = qs.iter().any(|q|
            q.segment_idx == seg_idx && matches!(q.marker, MarkerKind::Ent));
        if !any_span_this_seg {
            continue;
        }
        let tok_lo = seg.tok_lo;
        let tok_hi = tok_lo + seg.state_slice.len();
        let unit_rows_start = unit_index.len() / 2;
        let mut rows_added: usize = 0;
        for (gi, &(first_tok, _, _)) in seg.global_words.iter().enumerate() {
            if first_tok >= tok_lo && first_tok < tok_hi {
                let window_local = first_tok - tok_lo;
                let pos_in_full = seg_state_start_in_full[seg_idx] + window_local;
                unit_index.push(0);
                unit_index.push(pos_in_full as i64);
                window_word_char_ranges.push(seg.global_word_char_ranges[gi]);
                global_word_indices.push(gi);
                rows_added += 1;
            }
        }
        // Assign the slice to every span question targeting this segment.
        for (qi, q) in qs.iter().enumerate() {
            if q.segment_idx == seg_idx && matches!(q.marker, MarkerKind::Ent) {
                unit_slices_scratch[qi] = Some((unit_rows_start, rows_added));
            }
        }
    }

    // Non-span questions and span-with-zero-rows questions get (0, 0).
    let unit_slices: Vec<(usize, usize)> = unit_slices_scratch.into_iter()
        .map(|o| o.unwrap_or((0, 0))).collect();

    // Dummy opt_index row if ALL questions are span-only (the model
    // still expects a shape of [≥1, 3] here).
    let num_opts_eff = if running_opts == 0 {
        // Dummy opt_index row points at the FIRST segment's SEG
        // marker (any valid position inside the sequence works).
        let dummy_pos = seg_seg_marker_pos.first().copied().unwrap_or(0);
        opt_index.extend_from_slice(&[0, dummy_pos, 0]);
        1
    } else {
        running_opts as u32
    };
    // Dummy ent_index row when no span questions.
    let num_ents_eff = if running_ents == 0 {
        if ent_index.is_empty() {
            let dummy_pos = seg_seg_marker_pos.first().copied().unwrap_or(0);
            ent_index.extend_from_slice(&[0, dummy_pos]);
        }
        1
    } else {
        running_ents as u32
    };
    // Dummy unit_index row when no span question has any word.
    let num_words_u32 = if unit_index.is_empty() {
        unit_index.extend_from_slice(&[0, 0]);
        1
    } else {
        (unit_index.len() / 2) as u32
    };

    let seq_len = ids.len();
    if seq_len > max_seq_len {
        let state_len: usize = segments.iter().map(|s| s.state_slice.len()).sum();
        return Err(SchemaError::OverflowMaxSeq {
            seq_len,
            max_seq_len,
            num_questions: qs.len(),
            state_len,
        });
    }
    let input_ids: Vec<i64> = ids.iter().map(|&v| v as i64).collect();
    let attention: Vec<i64> = vec![1; seq_len];

    Ok(Assembly {
        input_ids,
        attention,
        q_index,
        opt_index,
        unit_index,
        ent_index,
        opt_slices,
        ent_slices,
        unit_slices,
        num_opts_eff,
        num_words_eff: num_words_u32,
        num_labels_eff: num_ents_eff,
        global_word_indices,
        window_word_char_ranges,
        per_question_segment_idx,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vela 2.0 marker ids (hard-coded in lib.rs; mirrored here
    // for test convenience).
    fn markers() -> Markers {
        Markers { bos: 2, eos: 1, q: 256000, o: 256001, e: 256006, sep_schema: 256003 }
    }

    const SEG_USER:    u32 = 256004;
    const SEG_ANSWER:  u32 = 256005;
    const SEG_CONTEXT: u32 = 256007;

    fn q_opt<'a>(qtoks: &'a [u32], opts: &'a [Vec<u32>]) -> QDef<'a> {
        QDef { qtoks, opt_toks: opts, marker: MarkerKind::Opt, segment_idx: 0 }
    }
    fn q_span<'a>(qtoks: &'a [u32], opts: &'a [Vec<u32>]) -> QDef<'a> {
        QDef { qtoks, opt_toks: opts, marker: MarkerKind::Ent, segment_idx: 0 }
    }
    fn single_seg<'a>(seg_marker: u32, state: &'a [u32]) -> Segment<'a> {
        Segment { seg_marker, state_slice: state, tok_lo: 0,
                  global_words: &[], global_word_char_ranges: &[] }
    }

    #[test]
    fn choice_plus_set_two_question_shape() {
        // Plan's Phase 2a validation: 2-question (Choice + Set).
        let qt_c  = vec![10, 11, 12];
        let qt_s  = vec![20, 21];
        let labc = vec![vec![100], vec![101], vec![102]];
        let labs = vec![vec![200], vec![201]];
        let state = vec![500, 501, 502];
        let qs = vec![q_opt(&qt_c, &labc), q_opt(&qt_s, &labs)];
        let segs = [single_seg(SEG_USER, &state)];
        let r = assemble_schema(&qs, &segs, &markers(), 8192)
            .expect("assemble should succeed");

        assert_eq!(r.q_index.len(), 8, "q_index must have 2 rows × 4 fields");
        assert_eq!(r.opt_slices, vec![(0, 3), (3, 2)]);
        assert_eq!(r.ent_slices, vec![(0, 0), (0, 0)]);
        assert_eq!(r.unit_slices, vec![(0, 0), (0, 0)]);
        assert_eq!(r.per_question_segment_idx, vec![0, 0]);

        assert_eq!(r.opt_index.len(), 15);
        let own_q_idx: Vec<i64> = (0..5).map(|i| r.opt_index[i * 3 + 2]).collect();
        assert_eq!(own_q_idx, vec![0, 0, 0, 1, 1]);

        let m = markers();
        let want_prefix: Vec<i64> = {
            let mut v: Vec<u32> = Vec::new();
            v.push(m.bos);
            v.push(m.q); v.extend_from_slice(&qt_c);
            for t in &labc { v.push(m.o); v.extend_from_slice(t); }
            v.push(m.q); v.extend_from_slice(&qt_s);
            for t in &labs { v.push(m.o); v.extend_from_slice(t); }
            v.push(m.sep_schema);
            v.push(SEG_USER);
            v.extend_from_slice(&state);
            v.push(m.eos);
            v.iter().map(|&x| x as i64).collect()
        };
        assert_eq!(r.input_ids, want_prefix);

        let seg_pos = want_prefix.iter().position(|&x| x == SEG_USER as i64).unwrap() as i64;
        let eos_pos = want_prefix.iter().position(|&x| x == m.eos as i64).unwrap() as i64;
        for q in 0..2 {
            assert_eq!(r.q_index[q * 4 + 2], seg_pos,  "q{} pool_start", q);
            assert_eq!(r.q_index[q * 4 + 3], eos_pos,  "q{} pool_end",   q);
        }

        assert_eq!(r.unit_index, vec![0, 0]);
        assert_eq!(r.num_words_eff, 1);
        assert_eq!(r.num_labels_eff, 1);
        assert_eq!(r.num_opts_eff, 5);
    }

    #[test]
    fn three_question_opt_head_slices() {
        let qt_c = vec![10]; let labc = vec![vec![100], vec![101], vec![102]];
        let qt_n = vec![20]; let labn = vec![vec![200], vec![201]];
        let qt_s = vec![30]; let labs = vec![vec![300], vec![301], vec![302], vec![303]];
        let state = vec![500];
        let qs = vec![q_opt(&qt_c, &labc), q_opt(&qt_n, &labn), q_opt(&qt_s, &labs)];
        let segs = [single_seg(SEG_USER, &state)];
        let r = assemble_schema(&qs, &segs, &markers(), 8192).unwrap();
        assert_eq!(r.opt_slices, vec![(0, 3), (3, 2), (5, 4)]);
        assert_eq!(r.num_opts_eff, 9);
        let own: Vec<i64> = (0..9).map(|i| r.opt_index[i * 3 + 2]).collect();
        assert_eq!(own, vec![0, 0, 0, 1, 1, 2, 2, 2, 2]);
    }

    #[test]
    fn mixed_opt_and_span_separates_markers() {
        let qt_c = vec![10]; let labc = vec![vec![100], vec![101]];
        let qt_e = vec![20]; let labe = vec![vec![200], vec![201], vec![202]];
        let state = vec![500, 501, 502];
        let words = vec![(0usize, 0u32, 3u32), (2, 3, 6)];
        let word_ranges = vec![(0u32, 3u32), (3, 6)];
        let qs = vec![q_opt(&qt_c, &labc), q_span(&qt_e, &labe)];
        let segs = [Segment {
            seg_marker: SEG_USER, state_slice: &state, tok_lo: 0,
            global_words: &words, global_word_char_ranges: &word_ranges,
        }];
        let r = assemble_schema(&qs, &segs, &markers(), 8192).unwrap();

        assert_eq!(r.opt_slices, vec![(0, 2), (2, 0)]);
        assert_eq!(r.ent_slices, vec![(0, 0), (0, 3)]);
        assert_eq!(r.unit_slices, vec![(0, 0), (0, 2)]);  // Span sees 2 words

        let m = markers();
        assert!(r.input_ids.iter().any(|&x| x == m.o as i64));
        assert!(r.input_ids.iter().any(|&x| x == m.e as i64));
        let first_o = r.input_ids.iter().position(|&x| x == m.o as i64).unwrap();
        let first_e = r.input_ids.iter().position(|&x| x == m.e as i64).unwrap();
        assert!(first_o < first_e);

        assert_eq!(r.num_words_eff, 2);
        assert_eq!(r.unit_index.len(), 4);
        assert_eq!(r.num_labels_eff, 3);
        assert_eq!(r.global_word_indices, vec![0, 1]);
    }

    #[test]
    fn single_question_choice_schema_matches_prefix_contract() {
        let qt = vec![10, 11]; let labs = vec![vec![100], vec![101], vec![102]];
        let state = vec![500, 501];
        let qs = vec![q_opt(&qt, &labs)];
        let segs = [single_seg(SEG_USER, &state)];
        let r = assemble_schema(&qs, &segs, &markers(), 8192).unwrap();
        let m = markers();
        let want: Vec<i64> = {
            let mut v: Vec<u32> = Vec::new();
            v.push(m.bos);
            v.push(m.q); v.extend_from_slice(&qt);
            for t in &labs { v.push(m.o); v.extend_from_slice(t); }
            v.push(m.sep_schema);
            v.push(SEG_USER); v.extend_from_slice(&state);
            v.push(m.eos);
            v.iter().map(|&x| x as i64).collect()
        };
        assert_eq!(r.input_ids, want);
        assert_eq!(r.opt_slices, vec![(0, 3)]);
    }

    #[test]
    fn span_window_filters_words_to_range() {
        let qt = vec![10]; let labs = vec![vec![100]];
        let global = vec![
            (0usize, 0u32, 3u32), (3, 4, 7), (6, 8, 11), (9, 12, 15),
        ];
        let ranges = vec![(0u32,3), (4,7), (8,11), (12,15)];
        let state_slice = vec![500, 501, 502, 503, 504, 505];
        let qs = vec![q_span(&qt, &labs)];
        let segs = [Segment {
            seg_marker: SEG_USER, state_slice: &state_slice, tok_lo: 3,
            global_words: &global, global_word_char_ranges: &ranges,
        }];
        let r = assemble_schema(&qs, &segs, &markers(), 8192).unwrap();
        assert_eq!(r.global_word_indices, vec![1, 2]);
        assert_eq!(r.num_words_eff, 2);
        assert_eq!(r.window_word_char_ranges, vec![(4, 7), (8, 11)]);
        assert_eq!(r.unit_slices, vec![(0, 2)]);
    }

    #[test]
    fn overflow_max_seq_reports_sizes() {
        let qt = vec![10]; let labs = vec![vec![100]];
        let state = vec![500; 100];
        let qs = vec![q_opt(&qt, &labs)];
        let segs = [single_seg(SEG_USER, &state)];
        let r = assemble_schema(&qs, &segs, &markers(), 10);
        match r {
            Err(SchemaError::OverflowMaxSeq { seq_len, max_seq_len, num_questions, state_len }) => {
                assert_eq!(max_seq_len, 10);
                assert_eq!(num_questions, 1);
                assert_eq!(state_len, 100);
                assert!(seq_len > max_seq_len);
            }
            other => panic!("expected OverflowMaxSeq, got {:?}", other),
        }
    }

    #[test]
    fn empty_span_state_rejected() {
        let qt = vec![10]; let labs = vec![vec![100]];
        let qs = vec![q_span(&qt, &labs)];
        let segs = [single_seg(SEG_USER, &[])];
        let r = assemble_schema(&qs, &segs, &markers(), 8192);
        assert!(matches!(r, Err(SchemaError::EmptySpanState)),
            "expected EmptySpanState, got {:?}", r.map(|_| ()));
    }

    // ─── Multi-segment tests (Item A — multi-`over` batches) ──────────

    #[test]
    fn two_questions_two_segments_distinct_pool_ranges() {
        // Choice-over-request + Noul-over-answer: schema must emit
        // SEG_USER before the request tokens and SEG_ANSWER before
        // the answer tokens, with each question's pool range
        // pointing at its own SEG.
        let qt_c = vec![10, 11]; let labc = vec![vec![100], vec![101]];
        let qt_n = vec![20, 21]; let labn = vec![vec![200], vec![201]];
        let req_toks = vec![500, 501, 502];
        let ans_toks = vec![600, 601];
        let mut qc = q_opt(&qt_c, &labc); qc.segment_idx = 0;
        let mut qn = q_opt(&qt_n, &labn); qn.segment_idx = 1;
        let qs = vec![qc, qn];
        let segs = [
            single_seg(SEG_USER,   &req_toks),
            single_seg(SEG_ANSWER, &ans_toks),
        ];
        let r = assemble_schema(&qs, &segs, &markers(), 8192).unwrap();

        // input_ids must carry both segments in order: SEG_USER
        // then SEG_ANSWER, each followed by its state tokens.
        let user_pos    = r.input_ids.iter().position(|&x| x == SEG_USER as i64).unwrap();
        let answer_pos  = r.input_ids.iter().position(|&x| x == SEG_ANSWER as i64).unwrap();
        assert!(user_pos < answer_pos);
        // Request tokens follow SEG_USER.
        for (i, &t) in req_toks.iter().enumerate() {
            assert_eq!(r.input_ids[user_pos + 1 + i], t as i64);
        }
        // Answer tokens follow SEG_ANSWER.
        for (i, &t) in ans_toks.iter().enumerate() {
            assert_eq!(r.input_ids[answer_pos + 1 + i], t as i64);
        }

        // Question 0 (Choice over request) pools over SEG_USER's range.
        //   pool_start = user_pos, pool_end = answer_pos (just past
        //   request toks; that's where the next SEG lives).
        assert_eq!(r.q_index[2], user_pos as i64);
        assert_eq!(r.q_index[3], answer_pos as i64);
        // Question 1 (Noul over answer) pools over SEG_ANSWER's range.
        //   pool_start = answer_pos, pool_end = eos_pos.
        let eos_pos = r.input_ids.iter().position(|&x| x == markers().eos as i64).unwrap();
        assert_eq!(r.q_index[1 * 4 + 2], answer_pos as i64);
        assert_eq!(r.q_index[1 * 4 + 3], eos_pos as i64);

        assert_eq!(r.per_question_segment_idx, vec![0, 1]);
    }

    #[test]
    fn two_segment_span_and_choice_unit_index_matches_target() {
        // Span-over-context + Choice-over-request: span's unit_index
        // rows must point at words from the CONTEXT segment, not
        // the request segment.
        let qt_e = vec![10]; let labe = vec![vec![100], vec![101]];
        let qt_c = vec![20]; let labc = vec![vec![200], vec![201]];
        let ctx_toks = vec![500, 501, 502, 503];
        let req_toks = vec![600, 601];
        let ctx_words = vec![(0usize, 0u32, 4u32), (2, 5, 9)];
        let ctx_word_ranges = vec![(0u32, 4u32), (5, 9)];
        let mut qe = q_span(&qt_e, &labe); qe.segment_idx = 0;
        let mut qc = q_opt(&qt_c, &labc);  qc.segment_idx = 1;
        let qs = vec![qe, qc];
        let segs = [
            Segment {
                seg_marker: SEG_CONTEXT, state_slice: &ctx_toks, tok_lo: 0,
                global_words: &ctx_words, global_word_char_ranges: &ctx_word_ranges,
            },
            single_seg(SEG_USER, &req_toks),
        ];
        let r = assemble_schema(&qs, &segs, &markers(), 8192).unwrap();

        // unit_index rows come from the CONTEXT segment's words.
        //   SEG_CONTEXT lands at position X; first word's first-tok
        //   is at X + 1 (right after the SEG marker); second word's
        //   first-tok is at X + 1 + 2 = X + 3 (words[1].first_tok=2).
        let ctx_pos = r.input_ids.iter().position(|&x| x == SEG_CONTEXT as i64).unwrap();
        assert_eq!(r.unit_index.len(), 4, "two words × 2 fields");
        assert_eq!(r.unit_index[0], 0);
        assert_eq!(r.unit_index[1], (ctx_pos + 1) as i64);
        assert_eq!(r.unit_index[2], 0);
        assert_eq!(r.unit_index[3], (ctx_pos + 3) as i64);
        // Span question's unit slice covers 2 rows starting at 0.
        assert_eq!(r.unit_slices[0], (0, 2));
        // Choice question gets zero unit slice.
        assert_eq!(r.unit_slices[1], (0, 0));
        assert_eq!(r.per_question_segment_idx, vec![0, 1]);
    }

    #[test]
    fn invalid_segment_idx_rejected() {
        let qt = vec![10]; let labs = vec![vec![100]];
        let mut q = q_opt(&qt, &labs); q.segment_idx = 5;
        let state = vec![500];
        let segs = [single_seg(SEG_USER, &state)];
        let r = assemble_schema(&[q], &segs, &markers(), 8192);
        assert!(matches!(r, Err(SchemaError::InvalidSegmentIdx { .. })));
    }
}
