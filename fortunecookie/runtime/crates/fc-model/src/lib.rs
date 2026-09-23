//! FC-0031 §43.7 — the `fc-model` developer-tooling library.
//!
//! The `fc-model` binary is a clap-driven front-end over three
//! commands the security-model layer needs at the operator seam:
//!
//! - [`inspect::run`] — dump a compiled model's vocabulary
//!   (principals, attributes, relationships, resources,
//!   capabilities) in JSON or human form.
//! - [`eval::run`] — run an [`security_model_core::IssuanceRule`]
//!   against a fixture [`security_model_iam::IdentityContext`] and
//!   print the [`security_model_iam::Decision`].
//! - [`attenuate::run`] — check that a child
//!   [`security_model_iam::AuthoritySet`] narrows a parent one and
//!   print the resulting [`security_model_iam::AttenuationSummary`].
//!
//! Each command reads a JSON file per input (model / rule /
//! identity / grant set) so the CLI is composable in shell
//! pipelines without needing a custom serialisation. The JSON
//! shapes are exactly what the underlying serde derives produce —
//! `serde_json::to_string_pretty` of the corresponding type is a
//! valid input for the corresponding command.

#![deny(missing_docs)]

/// The exit codes `fc-model` emits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitCode {
    /// Command succeeded.
    Allow = 0,
    /// Command completed but returned a Deny / Attenuation
    /// failure. Distinguished from a framing error so CI jobs can
    /// tell "the input parsed but the policy said no" apart from
    /// "the input was malformed."
    Deny = 1,
    /// Command completed but the evaluator could not determine
    /// allow or deny — FC-0033 `INDETERMINATE`. Distinguished
    /// from `Deny` so a shell pipeline can map it to a retryable
    /// HTTP response (503, "please try again once evidence
    /// catches up") rather than an explicit denial (403).
    /// FC-0033 §24 pins that transport semantics are the
    /// caller's choice; this exit code is the CLI's admission
    /// of that distinction.
    Indeterminate = 2,
    /// Input framing / JSON schema failure.
    Framing = 64,
    /// Configuration / file I/O failure.
    Config = 65,
}

impl From<ExitCode> for i32 {
    fn from(c: ExitCode) -> i32 {
        c as i32
    }
}

pub mod attenuate;
pub mod eval;
pub mod explain;
pub mod generate_sdk;
pub mod inspect;
pub mod visualize;
