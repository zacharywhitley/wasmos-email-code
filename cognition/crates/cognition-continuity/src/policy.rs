//! Destination-side policy — §11 of the design doc.

/// Steers preflight strictness on the destination.
///
/// Default = strict: same package required, no inline
/// artifacts, no prompt retokenize (redundant when tokenizer
/// identity matches).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinuityPolicy {
    /// When true, `RestoreError::TokenizerRetokenize` fires if
    /// the destination's tokenizer produces a different id
    /// stream from `prompt_text`. Disabled by default — it
    /// adds a full tokenizer pass at handoff time and is
    /// redundant when tokenizer identity already matches.
    pub verify_prompt_retokenize: bool,

    /// When true, envelopes carrying artifact bytes inline are
    /// accepted. Disabled by default — inline artifacts defeat
    /// Xet's whole point.
    pub allow_inline_artifact: bool,

    /// Whether to require the source's package `[package].digest`
    /// to match the destination's. Default = true. Loosening this
    /// lets a cross-build handoff work when only the source
    /// bytes differ (advanced use).
    pub require_identical_package: bool,

    /// Include the raw prompt text in the freeze envelope so a
    /// destination running with `verify_prompt_retokenize` can
    /// double-check. Source-side policy.
    pub include_prompt_text: bool,
}

impl Default for ContinuityPolicy {
    fn default() -> Self {
        Self {
            verify_prompt_retokenize: false,
            allow_inline_artifact: false,
            require_identical_package: true,
            include_prompt_text: false,
        }
    }
}
