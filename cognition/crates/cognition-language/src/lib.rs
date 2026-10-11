//! Phase 4 language semantics — chat templates + prompt IR
//! that sit ABOVE the engine SPI.
//!
//! Per §60 AD-8 of the LLM runtime spec, chat is above inference:
//! `Message[]` → apply chat template → prompt string → engine.
//! This crate owns that middle step; the engine (via
//! `cognition_llm::Session::generate`) then takes the resulting
//! prompt through its usual tokenize + decode path.
//!
//! # Scope
//!
//! All four §17 layers are in-tree as of Phase 4.5:
//!
//! ```text
//!   built-in template implementation           ← chatml + plain
//!   model-supplied declarative template        ← declarative (§4.5 landed 2026-09-27)
//!   imported Hugging Face/Jinja-compatible     ← jinja (§4.5 landed 2026-09-27, feature-gated)
//!   engine-supplied fallback                   ← Backend concern
//! ```
//!
//! The trait + built-in impls here are the "Cognition
//! intermediate representation" §17 asks for.  The blessed
//! built-ins ([`ChatMlTemplate`] / [`PlainTemplate`]) are
//! declarative render functions with no arbitrary code
//! execution.  [`DeclarativeTemplate`] extends that shape to
//! model-bundle-supplied specs (Llama-3 / Mistral / Gemma /
//! Alpaca preset factories included).  [`JinjaTemplate`] (behind
//! the `jinja` feature) covers HF-imported `chat_template`
//! fields via `minijinja` — pure-Rust, wasm-compatible.
//!
//! GGUF `tokenizer.chat_template` extraction lives in
//! [`template_source`]; the extracted Jinja source feeds
//! [`JinjaTemplate`] when the feature is enabled, or the
//! caller's own Jinja engine via
//! [`select_and_render_chat_template`]'s `apply_jinja` closure
//! when it isn't.
//!
//! # Layers
//!
//! ```text
//!   Application
//!       │  Vec<Message>
//!       ▼
//!   cognition-language  (ChatTemplate::render)
//!       │  String prompt
//!       ▼
//!   cognition_llm::Session::generate
//!       │
//!       ▼
//!   Backend (llama.cpp / TVM / ORT / remote)
//! ```

pub mod agent;
pub mod chatml;
pub mod declarative;
#[cfg(feature = "jinja")]
pub mod jinja;
pub mod plain;
pub mod template;
pub mod template_source;
pub mod tools;

#[cfg(feature = "structured-output")]
pub mod structured;
#[cfg(feature = "structured-output")]
pub mod validator;

pub use agent::{
    AgentError, AgentEvent, AgentLoop, AgentTranscript, ToolErrorMode, DEFAULT_MAX_TURNS,
};
pub use chatml::ChatMlTemplate;
pub use declarative::{DeclarativeError, DeclarativeSpec, DeclarativeTemplate, RoleSpec};
#[cfg(feature = "jinja")]
pub use jinja::{render_hf_chat_template, JinjaTemplate};
pub use plain::PlainTemplate;
pub use template::{ChatTemplate, TemplateError};
pub use template_source::{
    extract_gguf_chat_template, extract_hf_chat_template, resolve_template_source,
    select_and_render_chat_template, GgufError, HfError, ResolveError, SelectedTemplate,
    TemplateSource,
};
pub use tools::{
    ClosureHandler, PolicyDispatcher, ToolDispatcher, ToolError, ToolHandler, ToolRegistry,
};

#[cfg(feature = "structured-output")]
pub use structured::{json_schema_to_gbnf, json_schema_to_grammar, StructuredError};
#[cfg(feature = "structured-output")]
pub use validator::{validate, validate_json, ValidationError, ValidationReport};
