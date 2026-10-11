//! Data-driven chat-template — the §17 "model-supplied
//! declarative template" shape.
//!
//! Callers ship a serializable [`DeclarativeSpec`] as part of a
//! model bundle's manifest (or extract one from a downstream
//! artifact) and hand it to [`DeclarativeTemplate::from_spec`];
//! the resulting template implements [`ChatTemplate`] alongside
//! the blessed built-ins ([`crate::ChatMlTemplate`],
//! [`crate::PlainTemplate`]).
//!
//! Unlike the Jinja-shaped [`crate::JinjaTemplate`], a
//! declarative spec has no expression grammar — the render
//! function is a fixed pattern (`prefix` + per-message
//! `role.prefix` + `content` + per-message `role.suffix` +
//! `suffix` + optional generation prompt).  Safe by
//! construction: no arbitrary code execution, no I/O, no
//! sandbox to manage.
//!
//! # Coverage
//!
//! The shape covers the following common instruct formats
//! (see the tests at the bottom of this file for exact wire
//! form):
//!
//! * **ChatML** — Qwen / Nous / Yi.  Also
//!   [`crate::ChatMlTemplate`] as a hardcoded sibling.
//! * **Llama-3 Instruct** —
//!   `<|start_header_id|>role<|end_header_id|>\n\n…<|eot_id|>`.
//! * **Mistral / Mixtral Instruct** — `[INST] … [/INST]`.
//! * **Gemma Instruct** — `<start_of_turn>role\n…<end_of_turn>\n`.
//! * **Alpaca-style** — plain `### Instruction:\n…\n### Response:\n`.
//!
//! Templates that need conditional branching or loops (Falcon-
//! Instruct's `role.system.replace("assistant", "user")` trick,
//! any of HF's more baroque `chat_template` fields) don't fit
//! this shape and stay on the Jinja path.
//!
//! # Wire example
//!
//! ```json
//! {
//!   "id": "llama3-instruct",
//!   "prefix": "<|begin_of_text|>",
//!   "roles": {
//!     "system":    { "prefix": "<|start_header_id|>system<|end_header_id|>\n\n",
//!                    "suffix": "<|eot_id|>" },
//!     "user":      { "prefix": "<|start_header_id|>user<|end_header_id|>\n\n",
//!                    "suffix": "<|eot_id|>" },
//!     "assistant": { "prefix": "<|start_header_id|>assistant<|end_header_id|>\n\n",
//!                    "suffix": "<|eot_id|>" }
//!   },
//!   "role-aliases": { "developer": "system", "tool": "user" },
//!   "generation-prompt-role": "assistant"
//! }
//! ```

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use cognition_llm::{Content, Message, Role};

use crate::template::{ChatTemplate, TemplateError};

/// Per-role wrap.  Every message with the given role emits
/// `prefix` + `<content>` + `suffix`.  Both fields are literal
/// strings — no expansion syntax.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleSpec {
    /// Text emitted before the message content.  Typically the
    /// role's `<|start_header_id|>…<|end_header_id|>` framing
    /// or `[INST]` opener.
    #[serde(default)]
    pub prefix: String,
    /// Text emitted after the message content.  Typically the
    /// role's `<|eot_id|>` or `[/INST]` closer.
    #[serde(default)]
    pub suffix: String,
}

/// Serializable template spec — read from a model bundle
/// manifest or a downstream config.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclarativeSpec {
    /// Stable id used by [`ChatTemplate::id`].
    pub id: String,
    /// Text emitted once at the start of the render, before
    /// any message.  Common BOS placement for models like
    /// Llama-3 that expect `<|begin_of_text|>` up front.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Text emitted once at the end of the render, after every
    /// message (but before the optional generation prompt).
    /// Uncommon; most templates use per-role suffixes instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    /// One [`RoleSpec`] per role name.  Recognised names:
    /// `system`, `user`, `assistant`, `tool` (+ any additional
    /// name a caller declares via `role_aliases`).
    #[serde(default)]
    pub roles: BTreeMap<String, RoleSpec>,
    /// Additional role name → recognised role mappings.  Used
    /// to fold `Role::Developer` onto the `system` bucket, or
    /// to remap `Role::Tool` onto `user` for templates that
    /// don't distinguish.  Values MUST resolve to a key
    /// present in `roles`.
    #[serde(
        default,
        rename = "role-aliases",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub role_aliases: BTreeMap<String, String>,
    /// Role whose `prefix` gets appended at the end of the
    /// render when `add_generation_prompt=true` — signals to
    /// the model that it's the assistant's turn.  Typically
    /// `"assistant"`.  `None` disables the generation prompt.
    #[serde(default, rename = "generation-prompt-role", skip_serializing_if = "Option::is_none")]
    pub generation_prompt_role: Option<String>,
}

/// Concrete template built from a [`DeclarativeSpec`].
#[derive(Clone, Debug)]
pub struct DeclarativeTemplate {
    spec: DeclarativeSpec,
}

impl DeclarativeTemplate {
    /// Wrap a spec.  Fails when the spec references a role
    /// alias whose target isn't in `roles`, or names a
    /// generation-prompt-role that isn't in `roles`.
    pub fn from_spec(spec: DeclarativeSpec) -> Result<Self, DeclarativeError> {
        for (alias, target) in &spec.role_aliases {
            if !spec.roles.contains_key(target) {
                return Err(DeclarativeError::AliasTargetMissing {
                    alias: alias.clone(),
                    target: target.clone(),
                });
            }
        }
        if let Some(role) = &spec.generation_prompt_role {
            if !spec.roles.contains_key(role) {
                return Err(DeclarativeError::UnknownRole(role.clone()));
            }
        }
        Ok(Self { spec })
    }

    /// Read a spec from JSON bytes + wrap it.
    pub fn from_json(bytes: &[u8]) -> Result<Self, DeclarativeError> {
        let spec: DeclarativeSpec = serde_json::from_slice(bytes)
            .map_err(|e| DeclarativeError::Parse(e.to_string()))?;
        Self::from_spec(spec)
    }

    /// Read a spec from a JSON string.
    pub fn from_json_str(s: &str) -> Result<Self, DeclarativeError> {
        Self::from_json(s.as_bytes())
    }

    /// Borrow the underlying spec.
    pub fn spec(&self) -> &DeclarativeSpec {
        &self.spec
    }

    /// Resolve a message's [`Role`] into one of `spec.roles`'
    /// keys.  Role → name via the natural mapping (`Role::User`
    /// → `"user"`, …); `role_aliases` folds
    /// `Developer` / `Tool` / any custom role onto a target.
    fn role_key(&self, role: Role) -> Option<&str> {
        let natural: &str = match role {
            Role::System => "system",
            Role::Developer => "developer",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        if let Some(target) = self.spec.role_aliases.get(natural) {
            return Some(target.as_str());
        }
        if self.spec.roles.contains_key(natural) {
            Some(natural)
        } else {
            None
        }
    }
}

impl ChatTemplate for DeclarativeTemplate {
    fn id(&self) -> &str {
        &self.spec.id
    }

    fn render(
        &self,
        messages: &[Message],
        add_generation_prompt: bool,
    ) -> Result<String, TemplateError> {
        if messages.is_empty() {
            return Err(TemplateError::EmptyMessages);
        }
        let mut out = String::new();
        if let Some(prefix) = &self.spec.prefix {
            out.push_str(prefix);
        }
        for (i, msg) in messages.iter().enumerate() {
            let role_key = self
                .role_key(msg.role)
                .ok_or_else(|| TemplateError::UnsupportedRole {
                    index: i,
                    role: format!("{:?}", msg.role),
                })?;
            let role = self
                .spec
                .roles
                .get(role_key)
                .ok_or_else(|| TemplateError::UnsupportedRole {
                    index: i,
                    role: role_key.to_string(),
                })?;
            let text = extract_text(&msg.content, i)?;
            out.push_str(&role.prefix);
            out.push_str(&text);
            out.push_str(&role.suffix);
        }
        if let Some(suffix) = &self.spec.suffix {
            out.push_str(suffix);
        }
        if add_generation_prompt {
            if let Some(role_name) = &self.spec.generation_prompt_role {
                if let Some(role) = self.spec.roles.get(role_name) {
                    out.push_str(&role.prefix);
                }
            }
        }
        Ok(out)
    }
}

/// Errors specific to declarative-template construction.
/// Runtime rendering surfaces via [`TemplateError`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DeclarativeError {
    #[error("failed to parse declarative-template spec: {0}")]
    Parse(String),
    #[error("role alias {alias:?} → {target:?} references an unknown role")]
    AliasTargetMissing { alias: String, target: String },
    #[error("generation-prompt-role {0:?} is not declared in `roles`")]
    UnknownRole(String),
}

/// Text-extract helper — same behaviour as the built-in
/// templates use.  Multimodal content variants are rejected
/// (declarative shape is text-only).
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
                // Best-effort: matches ChatMlTemplate's shape.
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

// ── Preset spec constructors ─────────────────────────────────
//
// Convenience factories for the four most common instruct
// families.  Callers who don't want to author a JSON spec by
// hand call these; callers who want to override a field just
// call `.spec_mut()` after construction.

impl DeclarativeSpec {
    /// Llama-3 Instruct — `<|begin_of_text|>` +
    /// `<|start_header_id|>role<|end_header_id|>\n\n…<|eot_id|>`
    /// per role.
    pub fn llama3_instruct() -> Self {
        let mut roles = BTreeMap::new();
        for role in ["system", "user", "assistant"] {
            roles.insert(
                role.into(),
                RoleSpec {
                    prefix: format!("<|start_header_id|>{role}<|end_header_id|>\n\n"),
                    suffix: "<|eot_id|>".into(),
                },
            );
        }
        let mut aliases = BTreeMap::new();
        aliases.insert("developer".into(), "system".into());
        aliases.insert("tool".into(), "user".into());
        Self {
            id: "llama3-instruct".into(),
            prefix: Some("<|begin_of_text|>".into()),
            suffix: None,
            roles,
            role_aliases: aliases,
            generation_prompt_role: Some("assistant".into()),
        }
    }

    /// Mistral / Mixtral Instruct — `[INST] user [/INST] assistant </s>`.
    /// System messages fold into the first user message per
    /// Mistral's convention (a simpler approximation is: system
    /// as a separate `[INST]` block).
    pub fn mistral_instruct() -> Self {
        let mut roles = BTreeMap::new();
        roles.insert(
            "system".into(),
            RoleSpec {
                prefix: "[INST] ".into(),
                suffix: " [/INST]".into(),
            },
        );
        roles.insert(
            "user".into(),
            RoleSpec {
                prefix: "[INST] ".into(),
                suffix: " [/INST]".into(),
            },
        );
        roles.insert(
            "assistant".into(),
            RoleSpec {
                prefix: " ".into(),
                suffix: "</s>".into(),
            },
        );
        let mut aliases = BTreeMap::new();
        aliases.insert("developer".into(), "system".into());
        aliases.insert("tool".into(), "user".into());
        Self {
            id: "mistral-instruct".into(),
            prefix: Some("<s>".into()),
            suffix: None,
            roles,
            role_aliases: aliases,
            generation_prompt_role: None,
        }
    }

    /// Gemma Instruct — `<start_of_turn>role\n…<end_of_turn>\n`.
    pub fn gemma_instruct() -> Self {
        let mut roles = BTreeMap::new();
        for role in ["user", "model"] {
            roles.insert(
                role.into(),
                RoleSpec {
                    prefix: format!("<start_of_turn>{role}\n"),
                    suffix: "<end_of_turn>\n".into(),
                },
            );
        }
        let mut aliases = BTreeMap::new();
        aliases.insert("system".into(), "user".into());
        aliases.insert("developer".into(), "user".into());
        aliases.insert("assistant".into(), "model".into());
        aliases.insert("tool".into(), "user".into());
        Self {
            id: "gemma-instruct".into(),
            prefix: None,
            suffix: None,
            roles,
            role_aliases: aliases,
            generation_prompt_role: Some("model".into()),
        }
    }

    /// Alpaca-style — `### Instruction:\n…\n\n### Response:\n`.
    pub fn alpaca() -> Self {
        let mut roles = BTreeMap::new();
        roles.insert(
            "system".into(),
            RoleSpec {
                prefix: "".into(),
                suffix: "\n\n".into(),
            },
        );
        roles.insert(
            "user".into(),
            RoleSpec {
                prefix: "### Instruction:\n".into(),
                suffix: "\n\n".into(),
            },
        );
        roles.insert(
            "assistant".into(),
            RoleSpec {
                prefix: "### Response:\n".into(),
                suffix: "\n\n".into(),
            },
        );
        let mut aliases = BTreeMap::new();
        aliases.insert("developer".into(), "system".into());
        aliases.insert("tool".into(), "user".into());
        Self {
            id: "alpaca".into(),
            prefix: None,
            suffix: None,
            roles,
            role_aliases: aliases,
            generation_prompt_role: Some("assistant".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: Role, text: &str) -> Message {
        Message::text(role, text)
    }

    #[test]
    fn empty_messages_returns_empty_messages_error() {
        let tpl = DeclarativeTemplate::from_spec(DeclarativeSpec::chatml_equivalent()).unwrap();
        let err = tpl.render(&[], false).unwrap_err();
        assert!(matches!(err, TemplateError::EmptyMessages));
    }

    #[test]
    fn missing_role_key_reported_as_unsupported_role() {
        let mut spec = DeclarativeSpec::chatml_equivalent();
        spec.roles.remove("system"); // strip system
        spec.role_aliases.remove("developer");
        let tpl = DeclarativeTemplate::from_spec(spec).unwrap();
        let err = tpl
            .render(&[msg(Role::System, "hi")], false)
            .unwrap_err();
        assert!(matches!(err, TemplateError::UnsupportedRole { .. }));
    }

    #[test]
    fn alias_folds_developer_onto_system() {
        let tpl =
            DeclarativeTemplate::from_spec(DeclarativeSpec::chatml_equivalent()).unwrap();
        let out = tpl
            .render(
                &[msg(Role::Developer, "hi"), msg(Role::User, "there")],
                false,
            )
            .unwrap();
        // Developer message renders via the `system` prefix/suffix.
        assert!(out.contains("<|im_start|>system\n"));
        assert!(out.contains("hi<|im_end|>\n"));
    }

    #[test]
    fn generation_prompt_appends_role_prefix() {
        let tpl =
            DeclarativeTemplate::from_spec(DeclarativeSpec::chatml_equivalent()).unwrap();
        let out = tpl.render(&[msg(Role::User, "hi")], true).unwrap();
        assert!(
            out.ends_with("<|im_start|>assistant\n"),
            "expected trailing assistant prefix, got {out:?}"
        );
    }

    #[test]
    fn llama3_instruct_round_trips() {
        let tpl =
            DeclarativeTemplate::from_spec(DeclarativeSpec::llama3_instruct()).unwrap();
        let out = tpl
            .render(
                &[
                    msg(Role::System, "You are helpful."),
                    msg(Role::User, "Hi"),
                ],
                true,
            )
            .unwrap();
        assert!(out.starts_with("<|begin_of_text|>"));
        assert!(out.contains("<|start_header_id|>system<|end_header_id|>\n\nYou are helpful.<|eot_id|>"));
        assert!(out.contains("<|start_header_id|>user<|end_header_id|>\n\nHi<|eot_id|>"));
        assert!(out.ends_with("<|start_header_id|>assistant<|end_header_id|>\n\n"));
    }

    #[test]
    fn gemma_maps_system_and_assistant_via_aliases() {
        let tpl = DeclarativeTemplate::from_spec(DeclarativeSpec::gemma_instruct()).unwrap();
        let out = tpl
            .render(
                &[
                    msg(Role::System, "sys"),
                    msg(Role::User, "u"),
                    msg(Role::Assistant, "a"),
                ],
                true,
            )
            .unwrap();
        // system → user (via alias), assistant → model (via alias)
        assert!(out.contains("<start_of_turn>user\nsys<end_of_turn>\n"));
        assert!(out.contains("<start_of_turn>user\nu<end_of_turn>\n"));
        assert!(out.contains("<start_of_turn>model\na<end_of_turn>\n"));
        assert!(out.ends_with("<start_of_turn>model\n"));
    }

    #[test]
    fn from_json_str_round_trips() {
        let json = r#"{
            "id": "custom",
            "prefix": "<start>",
            "suffix": "<end>",
            "roles": {
                "user": { "prefix": "U:", "suffix": "\n" },
                "assistant": { "prefix": "A:", "suffix": "\n" }
            },
            "role-aliases": {
                "system": "user",
                "developer": "user",
                "tool": "user"
            },
            "generation-prompt-role": "assistant"
        }"#;
        let tpl = DeclarativeTemplate::from_json_str(json).unwrap();
        assert_eq!(tpl.id(), "custom");
        let out = tpl
            .render(&[msg(Role::User, "hi"), msg(Role::Assistant, "hey")], true)
            .unwrap();
        assert_eq!(out, "<start>U:hi\nA:hey\n<end>A:");
    }

    #[test]
    fn alias_to_missing_target_errors() {
        let mut spec = DeclarativeSpec::chatml_equivalent();
        spec.role_aliases
            .insert("bogus".into(), "nope-role".into());
        let err = DeclarativeTemplate::from_spec(spec).unwrap_err();
        assert!(matches!(err, DeclarativeError::AliasTargetMissing { .. }));
    }

    #[test]
    fn unknown_generation_prompt_role_errors() {
        let mut spec = DeclarativeSpec::chatml_equivalent();
        spec.generation_prompt_role = Some("nope".into());
        let err = DeclarativeTemplate::from_spec(spec).unwrap_err();
        assert!(matches!(err, DeclarativeError::UnknownRole(_)));
    }

    #[test]
    fn tool_content_renders_as_placeholder() {
        // ToolResult is legal for text-only templates via a
        // "[tool-result …]" placeholder — matches ChatMlTemplate.
        use cognition_llm::ToolResult;
        let tpl =
            DeclarativeTemplate::from_spec(DeclarativeSpec::chatml_equivalent()).unwrap();
        let msg = Message {
            role: Role::Tool,
            content: vec![Content::ToolResult(ToolResult {
                name: "search".into(),
                payload: vec![0, 1, 2],
                payload_media_type: "application/json".into(),
            })],
        };
        let out = tpl.render(&[msg], false).unwrap();
        assert!(out.contains("[tool-result search"));
    }

    #[test]
    fn image_content_rejected() {
        use cognition_llm::MediaRef;
        let tpl =
            DeclarativeTemplate::from_spec(DeclarativeSpec::chatml_equivalent()).unwrap();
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
}

/// Extra convenience — a spec that reproduces
/// [`crate::ChatMlTemplate`] verbatim.  Handy for tests + as a
/// starting point for authors of new declarative templates.
impl DeclarativeSpec {
    /// ChatML equivalent — matches [`crate::ChatMlTemplate`]
    /// byte-for-byte on the same message list.
    pub fn chatml_equivalent() -> Self {
        let mut roles = BTreeMap::new();
        for role in ["system", "user", "assistant", "tool"] {
            roles.insert(
                role.into(),
                RoleSpec {
                    prefix: format!("<|im_start|>{role}\n"),
                    suffix: "<|im_end|>\n".into(),
                },
            );
        }
        let mut aliases = BTreeMap::new();
        aliases.insert("developer".into(), "system".into());
        Self {
            id: "chatml".into(),
            prefix: None,
            suffix: None,
            roles,
            role_aliases: aliases,
            generation_prompt_role: Some("assistant".into()),
        }
    }
}
