//! Plain "role: text" template — the fallback for base
//! (non-instruct) models or when a caller explicitly wants no
//! special-token wrapping.
//!
//! Format:
//! ```text
//! System: You are a helpful assistant.
//! User: What is WebAssembly?
//! Assistant:
//! ```
//!
//! Non-text content is rejected the same way ChatML rejects
//! it. Tool results are rendered as inline text descriptions
//! for the same reason as ChatML.

use cognition_llm::{Content, Message, Role};

use crate::template::{ChatTemplate, TemplateError};

#[derive(Copy, Clone, Debug, Default)]
pub struct PlainTemplate;

impl PlainTemplate {
    pub fn new() -> Self {
        Self
    }
}

impl ChatTemplate for PlainTemplate {
    fn id(&self) -> &str {
        "plain"
    }

    fn render(
        &self,
        messages: &[Message],
        add_generation_prompt: bool,
    ) -> Result<String, TemplateError> {
        if messages.is_empty() {
            return Err(TemplateError::EmptyMessages);
        }
        let mut out = String::with_capacity(messages.len() * 32);
        for (i, msg) in messages.iter().enumerate() {
            let role = plain_role(msg.role);
            let text = extract_text(&msg.content, i)?;
            out.push_str(role);
            out.push_str(": ");
            out.push_str(&text);
            out.push('\n');
        }
        if add_generation_prompt {
            out.push_str("Assistant: ");
        }
        Ok(out)
    }
}

fn plain_role(role: Role) -> &'static str {
    match role {
        Role::System | Role::Developer => "System",
        Role::User => "User",
        Role::Assistant => "Assistant",
        Role::Tool => "Tool",
    }
}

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
                buf.push_str(&format!("[tool-result {}]", tr.name));
            }
        }
    }
    if buf.is_empty() {
        return Err(TemplateError::NoTextContent { index });
    }
    Ok(buf)
}
