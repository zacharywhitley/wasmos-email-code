//! GLiNER input-prompt construction.
//!
//! GLiNER prepends a caller-supplied label vocabulary to the input text
//! using a small set of special tokens the model was trained to
//! recognise. The exact tokens are stored in the model's
//! `added_tokens.json` (`<<ENT>>` before each label, `<<SEP>>` between
//! labels and text, per the reference GLiNER Python
//! `data_processor.py`).
//!
//! For `knowledgator/gliner-multitask-v1.0` the tokens are:
//!   - `<<ENT>>`  — precedes every label
//!   - `<<SEP>>`  — separates the label block from the text
//!
//! The final prompt shape is:
//!
//! ```text
//! "<<ENT>>label1<<ENT>>label2 ... <<ENT>>labelN<<SEP>>text"
//! ```
//!
//! Whitespace between the special tokens is deliberately absent — the
//! tokenizer treats `<<ENT>>` / `<<SEP>>` as single tokens (declared in
//! `added_tokens.json`) that self-delimit. Inserting extra whitespace
//! would shift the byte offsets the decoder relies on when mapping
//! token spans back to char spans.
//!
//! Verify against real model: the `special_tokens_map.json` / `added_
//! tokens.json` for the shipped `knowledgator/gliner-multitask-v1.0`
//! confirm the exact strings. If a future GLiNER variant uses different
//! marker tokens, thread them through the `PromptTokens` struct rather
//! than hard-coding.


/// The special-token vocabulary GLiNER uses at prompt-construction time.
///
/// Defaulted to the `knowledgator/gliner-multitask-v1.0` values via
/// [`PromptTokens::default_gliner_multitask_v1`]. A future checkpoint
/// with different marker strings can construct its own instance.
#[derive(Debug, Clone)]
pub struct PromptTokens {
    /// Precedes each label. Reference model: `"<<ENT>>"`.
    pub ent: &'static str,
    /// Separates the label block from the text. Reference model:
    /// `"<<SEP>>"`.
    pub sep: &'static str,
}

impl PromptTokens {
    /// The tokens `knowledgator/gliner-multitask-v1.0` was trained
    /// with. Matches the `added_tokens.json` shipped with the model.
    pub const fn default_gliner_multitask_v1() -> Self {
        Self {
            ent: "<<ENT>>",
            sep: "<<SEP>>",
        }
    }
}

impl Default for PromptTokens {
    fn default() -> Self {
        Self::default_gliner_multitask_v1()
    }
}

/// Build the GLiNER input prompt from a label vocabulary and text.
///
/// The output is fed straight into the tokenizer's `encode(prompt,
/// true)` call. Whitespace between the special tokens is intentionally
/// omitted — the tokenizer treats `<<ENT>>` / `<<SEP>>` as single
/// tokens that self-delimit; extra whitespace would shift the byte
/// offsets the decoder later relies on.
///
/// Panics: never. Empty `labels` produces `"<<SEP>>text"` which the
/// caller should reject upstream (via `NerError::InvalidInput`) — this
/// function stays permissive so it can be unit-tested with pathological
/// inputs.
pub fn build_prompt(tokens: &PromptTokens, labels: &[String], text: &str) -> String {
    // Preallocate: sum of label byte-lengths + one `<<ENT>>` per label
    // + `<<SEP>>` + text. Overshooting is cheap; undershooting causes a
    // reallocation on a hot path.
    let cap = labels.iter().map(|l| l.len() + tokens.ent.len()).sum::<usize>()
        + tokens.sep.len()
        + text.len();
    let mut out = String::with_capacity(cap);
    for label in labels {
        out.push_str(tokens.ent);
        out.push_str(label);
    }
    out.push_str(tokens.sep);
    out.push_str(text);
    out
}

/// Compute how many prompt-side tokens the tokenized prompt will spend
/// on the label block (approximate: assumes each `<<ENT>>` + label
/// resolves to a bounded token count; used at decode time to skip past
/// the label prefix when mapping model outputs back to text offsets).
///
/// This is a rough upper bound — the real token count is what the
/// tokenizer reports via `encoding.offsets`. Callers use this only for
/// budgeting (e.g., early-reject if labels alone would blow past the
/// model's positional range).
pub fn approx_label_token_count(labels: &[String]) -> usize {
    // Each label spends: 1 marker token (`<<ENT>>`) + roughly
    // (label_bytes / 3) BPE subwords (rough English-mean; overshoots
    // for CJK and undershoots for programming-token-heavy text). Rounded
    // up so single-byte labels don't count as zero subwords.
    labels
        .iter()
        .map(|l| 1 + (l.len() / 3).max(1))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn prompt_shape_single_label() {
        let toks = PromptTokens::default();
        let out = build_prompt(&toks, &labels(&["person"]), "Alice went home.");
        assert_eq!(out, "<<ENT>>person<<SEP>>Alice went home.");
    }

    #[test]
    fn prompt_shape_multi_label() {
        let toks = PromptTokens::default();
        let out = build_prompt(&toks, &labels(&["person", "organization", "date"]), "Bill Gates founded Microsoft in 1975.");
        assert_eq!(
            out,
            "<<ENT>>person<<ENT>>organization<<ENT>>date<<SEP>>Bill Gates founded Microsoft in 1975."
        );
    }

    #[test]
    fn prompt_no_whitespace_between_markers() {
        // Regression guard: whitespace between `<<ENT>>` and label
        // would shift decoder char offsets and silently break
        // extractions.
        let toks = PromptTokens::default();
        let out = build_prompt(&toks, &labels(&["a", "b"]), "x");
        assert!(!out.contains("<<ENT>> "));
        assert!(!out.contains(" <<ENT>>"));
        assert!(!out.contains("<<SEP>> "));
        assert!(!out.contains(" <<SEP>>"));
    }

    #[test]
    fn prompt_permissive_on_empty_labels() {
        // The function stays permissive — caller-side validation
        // (`NerError::InvalidInput`) is what rejects empty labels; this
        // test locks in that build_prompt itself doesn't panic.
        let toks = PromptTokens::default();
        let out = build_prompt(&toks, &[], "just text");
        assert_eq!(out, "<<SEP>>just text");
    }

    #[test]
    fn prompt_permissive_on_empty_text() {
        let toks = PromptTokens::default();
        let out = build_prompt(&toks, &labels(&["thing"]), "");
        assert_eq!(out, "<<ENT>>thing<<SEP>>");
    }

    #[test]
    fn prompt_preserves_label_case_and_spaces() {
        // Labels can be multi-word ("legal entity", "phone number"); the
        // seam matches labels by exact string equality so casing and
        // spaces flow through unchanged.
        let toks = PromptTokens::default();
        let out = build_prompt(&toks, &labels(&["Legal Entity", "phone number"]), "text");
        assert_eq!(out, "<<ENT>>Legal Entity<<ENT>>phone number<<SEP>>text");
    }

    #[test]
    fn approx_label_token_count_scales_with_label_count() {
        let n_small = approx_label_token_count(&labels(&["a", "b"]));
        let n_large = approx_label_token_count(&labels(&["a", "b", "c", "d", "e"]));
        assert!(n_large > n_small);
    }
}
