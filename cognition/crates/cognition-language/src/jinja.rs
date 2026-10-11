//! Jinja-compatible chat-template renderer via `minijinja`.
//!
//! Gated behind the `jinja` feature so callers that don't need
//! HF-imported templates keep a small dep tree.  When enabled,
//! this module supplies the missing "apply_jinja" side of
//! [`crate::select_and_render_chat_template`] — no need for the
//! caller to plug their own Jinja engine.
//!
//! # Compatibility
//!
//! `minijinja` implements the Jinja2 language subset HF chat
//! templates rely on: variable expansion, `{% for %}` loops,
//! `{% if %}/{% elif %}/{% else %}` conditionals, filters
//! (`upper`, `lower`, `default`, `trim`, `strip`, etc.), and
//! whitespace-control shorthands.  Templates that call out to
//! Python-only Jinja features (custom filters registered on the
//! side, `raise_exception`) surface as render errors and stay
//! on the model's side.
//!
//! # Render context
//!
//! The template runs with two variables in scope:
//!
//! * `messages` — list of `{ role, content }` records, one per
//!   input [`cognition_llm::Message`].  `content` is the text
//!   contents joined (multimodal content isn't representable
//!   in Jinja and is rejected upstream); `role` is the natural
//!   name (`"system"` / `"user"` / `"assistant"` / `"developer"`
//!   / `"tool"`).
//! * `add_generation_prompt` — bool matching the trait method
//!   arg.  HF templates key on this to append the assistant-
//!   turn marker.
//!
//! Additional variables (bos_token / eos_token / tools / …) are
//! supported via [`JinjaTemplate::with_context_var`].

use std::collections::BTreeMap;

use serde::Serialize;

use cognition_llm::{Content, Message, Role};

use crate::template::{ChatTemplate, TemplateError};

/// One rendered message the Jinja template sees.  Fields
/// mirror the shape HF templates expect.
#[derive(Debug, Clone, Serialize)]
struct RenderedMessage {
    role: &'static str,
    content: String,
}

/// Jinja-shaped chat template.  Construct with
/// [`JinjaTemplate::from_source`]; callers layering extra
/// context variables (bos_token, eos_token, tools) do so via
/// [`Self::with_context_var`].
pub struct JinjaTemplate {
    id: String,
    source: String,
    context: BTreeMap<String, serde_json::Value>,
}

impl JinjaTemplate {
    /// Build from a Jinja source string.  The `id` is what
    /// [`ChatTemplate::id`] returns — typically the model's
    /// canonical id (`"llama-3-instruct"`, `"mistral-instruct"`,
    /// or an HF repo path).
    pub fn from_source(id: impl Into<String>, source: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            source: source.into(),
            context: BTreeMap::new(),
        }
    }

    /// Layer an additional context variable — HF templates
    /// often reference `bos_token`, `eos_token`, `tools`, or
    /// custom flags.  Values can be any JSON-serializable
    /// shape (strings, lists, records).
    pub fn with_context_var(
        mut self,
        name: impl Into<String>,
        value: impl Into<serde_json::Value>,
    ) -> Self {
        self.context.insert(name.into(), value.into());
        self
    }

    /// Read the underlying Jinja source.
    pub fn source(&self) -> &str {
        &self.source
    }
}

impl std::fmt::Debug for JinjaTemplate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JinjaTemplate")
            .field("id", &self.id)
            .field("source_len", &self.source.len())
            .field("context_keys", &self.context.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ChatTemplate for JinjaTemplate {
    fn id(&self) -> &str {
        &self.id
    }

    fn render(
        &self,
        messages: &[Message],
        add_generation_prompt: bool,
    ) -> Result<String, TemplateError> {
        if messages.is_empty() {
            return Err(TemplateError::EmptyMessages);
        }
        let mut rendered = Vec::with_capacity(messages.len());
        for (i, m) in messages.iter().enumerate() {
            rendered.push(RenderedMessage {
                role: role_str(m.role),
                content: extract_text(&m.content, i)?,
            });
        }

        let mut env = minijinja::Environment::new();
        env.set_undefined_behavior(minijinja::UndefinedBehavior::Chainable);
        env.add_template("chat", &self.source).map_err(|e| {
            TemplateError::JinjaError {
                message: format!("parse: {e}"),
            }
        })?;
        let template = env.get_template("chat").map_err(|e| {
            TemplateError::JinjaError {
                message: format!("lookup: {e}"),
            }
        })?;

        // Assemble the render context — messages + gen prompt
        // + caller-declared extras.
        let mut ctx = self.context.clone();
        ctx.insert(
            "messages".into(),
            serde_json::to_value(&rendered).unwrap_or(serde_json::Value::Null),
        );
        ctx.insert(
            "add_generation_prompt".into(),
            serde_json::Value::Bool(add_generation_prompt),
        );

        template
            .render(&ctx)
            .map_err(|e| TemplateError::JinjaError {
                message: format!("render: {e}"),
            })
    }
}

/// Convenience: render one Jinja source string in a single
/// call.  Consumed by
/// [`crate::select_and_render_chat_template`]'s `apply_jinja`
/// arg when the caller wants to delegate Jinja rendering to
/// this crate.
///
/// `template_id` is threaded through to the resulting error
/// path but doesn't appear in the render output.
pub fn render_hf_chat_template(
    template_id: &str,
    source: &str,
    messages: &[Message],
    add_generation_prompt: bool,
) -> Result<String, TemplateError> {
    let tpl = JinjaTemplate::from_source(template_id, source);
    tpl.render(messages, add_generation_prompt)
}

/// Convert a [`cognition_llm::Role`] to the natural HF chat-
/// template role name.
fn role_str(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::Developer => "developer",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// Concatenate text pieces + reject multimodal.  Same shape as
/// [`crate::declarative::extract_text`] / ChatMlTemplate.
fn extract_text(content: &[Content], index: usize) -> Result<String, TemplateError> {
    let mut buf = String::new();
    for c in content {
        match c {
            Content::Text(t) => buf.push_str(t),
            Content::Image(_) => {
                return Err(TemplateError::UnsupportedContent {
                    index,
                    variant: "image",
                });
            }
            Content::Audio(_) => {
                return Err(TemplateError::UnsupportedContent {
                    index,
                    variant: "audio",
                });
            }
            Content::Document(_) => {
                return Err(TemplateError::UnsupportedContent {
                    index,
                    variant: "document",
                });
            }
            Content::ToolResult(tr) => {
                buf.push_str(&format!(
                    "[tool-result {} ({} bytes, {})]",
                    tr.name,
                    tr.payload.len(),
                    tr.payload_media_type
                ));
            }
        }
    }
    if buf.is_empty() {
        return Err(TemplateError::NoTextContent { index });
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: Role, text: &str) -> Message {
        Message::text(role, text)
    }

    #[test]
    fn simple_jinja_template_renders() {
        // HF-style ChatML template (simplified).
        let src = r#"{% for m in messages -%}
<|im_start|>{{ m.role }}
{{ m.content }}<|im_end|>
{% endfor -%}
{%- if add_generation_prompt -%}<|im_start|>assistant
{%- endif -%}"#;
        let tpl = JinjaTemplate::from_source("chatml-jinja", src);
        let out = tpl
            .render(
                &[msg(Role::System, "hi"), msg(Role::User, "there")],
                true,
            )
            .unwrap();
        assert!(out.contains("<|im_start|>system\nhi<|im_end|>"));
        assert!(out.contains("<|im_start|>user\nthere<|im_end|>"));
        assert!(out.ends_with("<|im_start|>assistant"));
    }

    #[test]
    fn empty_messages_returns_empty_error() {
        let tpl = JinjaTemplate::from_source("x", "");
        let err = tpl.render(&[], false).unwrap_err();
        assert!(matches!(err, TemplateError::EmptyMessages));
    }

    #[test]
    fn parse_error_reports_jinja_error() {
        // Bad Jinja — dangling `{%`.
        let tpl = JinjaTemplate::from_source("x", "{% for ");
        let err = tpl.render(&[msg(Role::User, "hi")], false).unwrap_err();
        assert!(matches!(err, TemplateError::JinjaError { .. }));
    }

    #[test]
    fn context_var_available_to_template() {
        let src = "{{ bos_token }}{% for m in messages %}{{ m.content }}{% endfor %}";
        let tpl = JinjaTemplate::from_source("x", src)
            .with_context_var("bos_token", serde_json::Value::String("<s>".into()));
        let out = tpl.render(&[msg(Role::User, "hi")], false).unwrap();
        assert_eq!(out, "<s>hi");
    }

    #[test]
    fn add_generation_prompt_conditional_honored() {
        let src = "{% for m in messages %}{{ m.content }}{% endfor %}\
                   {% if add_generation_prompt %}>>{% endif %}";
        let tpl = JinjaTemplate::from_source("x", src);
        let with_prompt = tpl.render(&[msg(Role::User, "hi")], true).unwrap();
        let without = tpl.render(&[msg(Role::User, "hi")], false).unwrap();
        assert_eq!(with_prompt, "hi>>");
        assert_eq!(without, "hi");
    }

    #[test]
    fn render_hf_chat_template_convenience_function() {
        let src = "{% for m in messages %}[{{ m.role }}]{{ m.content }}{% endfor %}";
        let out = render_hf_chat_template(
            "test",
            src,
            &[msg(Role::User, "hi"), msg(Role::Assistant, "hello")],
            false,
        )
        .unwrap();
        assert_eq!(out, "[user]hi[assistant]hello");
    }

    #[test]
    fn multimodal_content_rejected() {
        use cognition_llm::MediaRef;
        let tpl = JinjaTemplate::from_source("x", "{{ messages }}");
        let msg = Message {
            role: Role::User,
            content: vec![Content::Image(MediaRef {
                tri: "some-tri".into(),
                media_type: "image/png".into(),
            })],
        };
        let err = tpl.render(&[msg], false).unwrap_err();
        assert!(matches!(err, TemplateError::UnsupportedContent { .. }));
    }

    #[test]
    fn llama3_jinja_template_shape_renders() {
        // Approximation of Meta's Llama-3 Instruct HF template
        // (simplified — the real thing has additional edge
        // cases for tool_calls + system_message).  Tests the
        // shape minijinja handles cleanly.
        let src = r#"{{ bos_token }}{% for m in messages -%}
<|start_header_id|>{{ m.role }}<|end_header_id|>

{{ m.content }}<|eot_id|>
{%- endfor %}
{%- if add_generation_prompt -%}
<|start_header_id|>assistant<|end_header_id|>

{%- endif -%}"#;
        let out = render_hf_chat_template(
            "llama3-jinja",
            src,
            &[
                msg(Role::System, "You are helpful."),
                msg(Role::User, "Hi"),
            ],
            true,
        );
        let out = out.unwrap();
        // We laid `bos_token` off in this test — undefined
        // behavior chainable means the expansion renders empty.
        assert!(out.contains("<|start_header_id|>system<|end_header_id|>"));
        assert!(out.contains("You are helpful.<|eot_id|>"));
        assert!(out.contains("<|start_header_id|>user<|end_header_id|>"));
        assert!(out.ends_with("<|start_header_id|>assistant<|end_header_id|>"));
    }
}
