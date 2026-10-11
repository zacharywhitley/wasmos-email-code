//! ChatML template — the format Qwen, Nous, and many other
//! modern instruct models expect.
//!
//! Format:
//! ```text
//! <|im_start|>system
//! You are a helpful assistant.<|im_end|>
//! <|im_start|>user
//! What is WebAssembly?<|im_end|>
//! <|im_start|>assistant
//! ```
//!
//! `<|im_start|>` / `<|im_end|>` are ChatML's canonical
//! delimiters — models trained with this format recognize them
//! as special tokens. Templates for models using a different
//! format (Llama 3 instruct, Gemma, Mistral) get their own
//! sibling modules.
//!
//! Multimodal content (image / audio / document) is REJECTED —
//! ChatML is a text-only template. Multimodal chat rendering
//! lives with vision-language-specific templates.

use cognition_llm::{Content, Message, Role};

use crate::template::{ChatTemplate, TemplateError};

/// ChatML template — the format Qwen / Nous / Yi / …instruct
/// models use.
#[derive(Copy, Clone, Debug, Default)]
pub struct ChatMlTemplate;

impl ChatMlTemplate {
    pub fn new() -> Self {
        Self
    }
}

impl ChatTemplate for ChatMlTemplate {
    fn id(&self) -> &str {
        "chatml"
    }

    fn render(
        &self,
        messages: &[Message],
        add_generation_prompt: bool,
    ) -> Result<String, TemplateError> {
        if messages.is_empty() {
            return Err(TemplateError::EmptyMessages);
        }

        let mut out = String::with_capacity(
            messages.iter().map(|m| approx_message_len(m) + 32).sum(),
        );

        for (i, msg) in messages.iter().enumerate() {
            let role = chatml_role(msg.role).ok_or_else(|| TemplateError::UnsupportedRole {
                index: i,
                role: format!("{:?}", msg.role),
            })?;
            let text = extract_text(&msg.content, i)?;

            out.push_str("<|im_start|>");
            out.push_str(role);
            out.push('\n');
            out.push_str(&text);
            out.push_str("<|im_end|>\n");
        }

        if add_generation_prompt {
            out.push_str("<|im_start|>assistant\n");
        }
        Ok(out)
    }
}

fn chatml_role(role: Role) -> Option<&'static str> {
    match role {
        Role::System | Role::Developer => Some("system"),
        Role::User => Some("user"),
        Role::Assistant => Some("assistant"),
        // `tool` is legal ChatML in some variants (usually
        // "tool"), but the base spec is user/assistant/system.
        // Tool-call plumbing lands with §19 in a follow-on that
        // ships a tool-aware template variant.
        Role::Tool => Some("tool"),
    }
}

/// Concatenate the text pieces of a message; error out on any
/// non-text variant (ChatML is text-only) or on an empty
/// message.
fn extract_text(content: &[Content], index: usize) -> Result<String, TemplateError> {
    let mut buf = String::new();
    for c in content {
        match c {
            Content::Text(t) => buf.push_str(t),
            Content::Image(_) => {
                return Err(TemplateError::UnsupportedContent {
                    index,
                    variant: "image",
                })
            }
            Content::Audio(_) => {
                return Err(TemplateError::UnsupportedContent {
                    index,
                    variant: "audio",
                })
            }
            Content::Document(_) => {
                return Err(TemplateError::UnsupportedContent {
                    index,
                    variant: "document",
                })
            }
            Content::ToolResult(tr) => {
                // Best-effort: render tool result as text using
                // its declared media type. Real §19 tool-call
                // wiring lands with the tool-aware template.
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

fn approx_message_len(m: &Message) -> usize {
    m.content
        .iter()
        .map(|c| match c {
            Content::Text(t) => t.len(),
            _ => 0,
        })
        .sum()
}
