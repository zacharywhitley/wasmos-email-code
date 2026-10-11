//! `ChatTemplate` trait + shared errors.
//!
//! Every built-in template implements the same interface so a
//! caller can swap between them by construction. Custom
//! templates (loaded from GGUF metadata, HF Jinja imports)
//! land as additional impls of this trait.

use thiserror::Error;

use cognition_llm::Message;

/// Render a list of chat [`Message`]s into a single flat
/// prompt string suitable for `Session::generate`.
///
/// Implementations MUST be pure: no I/O, no arbitrary code
/// execution — §17 discipline. If a caller needs a template
/// that runs arbitrary code (Jinja, Handlebars), it lives
/// behind a separate feature gate with its own safety
/// review — not here.
///
/// `add_generation_prompt` controls whether the template
/// appends the "now it's the assistant's turn" marker so the
/// model knows to start emitting a reply. Set true for the
/// normal chat use case (caller wants a completion); false
/// when re-rendering an already-complete conversation for
/// something like token-counting.
pub trait ChatTemplate: Send + Sync + std::fmt::Debug {
    /// Stable id used for logging / lockfiles ("chatml",
    /// "plain", "llama3-instruct", …). Not a display name.
    fn id(&self) -> &str;

    fn render(
        &self,
        messages: &[Message],
        add_generation_prompt: bool,
    ) -> Result<String, TemplateError>;
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum TemplateError {
    #[error("empty message list")]
    EmptyMessages,

    #[error(
        "message at index {index} has role {role} which this template does not accept"
    )]
    UnsupportedRole { index: usize, role: String },

    #[error(
        "message at index {index} has content variant {variant} which this template does not accept — text-only templates reject image/audio/document/tool-result"
    )]
    UnsupportedContent { index: usize, variant: &'static str },

    #[error("message at index {index} has no text content")]
    NoTextContent { index: usize },

    /// A Jinja-shaped template ([`crate::jinja::JinjaTemplate`],
    /// under the `jinja` feature) failed to parse or render.
    /// `message` carries the underlying `minijinja::Error`
    /// display.  Landing here means the caller-supplied Jinja
    /// source has a bug — not a chat-template shape violation.
    #[error("jinja template error: {message}")]
    JinjaError { message: String },
}
