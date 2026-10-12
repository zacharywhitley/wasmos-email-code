//! Input / output name synthesis and resolution.
//!
//! ExecuTorch's `MethodMeta` exposes only positional indices + type
//! tags — the `.pte` serializer does not preserve the exported PyTorch
//! parameter names. We synthesize `input_N` / `output_N` (and
//! `output` for the single-output case) and enforce the convention on
//! the read side.

pub fn synth_input_names(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("input_{i}")).collect()
}

pub fn synth_output_names(n: usize) -> Vec<String> {
    if n == 1 {
        vec!["output".to_string()]
    } else {
        (0..n).map(|i| format!("output_{i}")).collect()
    }
}

/// Turn `"input_3"` back into `3`. Returns the parsed index if the
/// name is recognized, else `None` — callers surface `None` as
/// `runtime-error::invalid-input`.
///
/// Recognises both the synthesized `input_N` convention (the .pte
/// serializer discards names, so wasi-nn-executorch's default) AND
/// the BERT-family conventional trio (`input_ids` → 0,
/// `attention_mask` → 1, `token_type_ids` → 2). The BERT alias set
/// is a fixed positional convention — the wasi:nn caller MUST
/// still pass them in that order, but callers who assemble
/// NamedTensors from a tokenizer output (`input_ids`,
/// `attention_mask`, `token_type_ids`) can hand off directly
/// without a translation layer.
///
/// The alias set covers the 2-input variant (fill-mask exports)
/// too — `attention_mask` maps to index 1 there, matching
/// optimum-executorch's positional convention for that recipe.
pub fn resolve_input_index(name: &str, num_inputs: usize) -> Option<usize> {
    if let Some(rest) = name.strip_prefix("input_") {
        if let Ok(idx) = rest.parse::<usize>() {
            return (idx < num_inputs).then_some(idx);
        }
    }
    let bert_idx = match name {
        "input_ids" => Some(0usize),
        "attention_mask" => Some(1),
        "token_type_ids" => Some(2),
        _ => None,
    }?;
    (bert_idx < num_inputs).then_some(bert_idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synth_output_names_single_is_output() {
        let names = synth_output_names(1);
        assert_eq!(names, vec!["output"]);
    }

    #[test]
    fn synth_output_names_multi_is_zero_indexed() {
        let names = synth_output_names(3);
        assert_eq!(names, vec!["output_0", "output_1", "output_2"]);
    }

    #[test]
    fn synth_input_names_zero_indexed() {
        let names = synth_input_names(2);
        assert_eq!(names, vec!["input_0", "input_1"]);
    }

    #[test]
    fn resolve_input_index_accepts_synthesized() {
        assert_eq!(resolve_input_index("input_0", 3), Some(0));
        assert_eq!(resolve_input_index("input_2", 3), Some(2));
    }

    #[test]
    fn resolve_input_index_rejects_out_of_range() {
        assert_eq!(resolve_input_index("input_5", 3), None);
    }

    #[test]
    fn resolve_input_index_rejects_arbitrary_names() {
        assert_eq!(resolve_input_index("x", 3), None);
        assert_eq!(resolve_input_index("input_", 3), None);
        assert_eq!(resolve_input_index("inputs_0", 3), None);
    }

    #[test]
    fn resolve_input_index_bert_aliases_in_range() {
        assert_eq!(resolve_input_index("input_ids", 3), Some(0));
        assert_eq!(resolve_input_index("attention_mask", 3), Some(1));
        assert_eq!(resolve_input_index("token_type_ids", 3), Some(2));
    }

    #[test]
    fn resolve_input_index_bert_aliases_two_input_variant() {
        // fill-mask export: only 2 inputs, so token_type_ids is out of range.
        assert_eq!(resolve_input_index("input_ids", 2), Some(0));
        assert_eq!(resolve_input_index("attention_mask", 2), Some(1));
        assert_eq!(resolve_input_index("token_type_ids", 2), None);
    }
}
