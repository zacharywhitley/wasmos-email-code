//! Template rendering behavior — the primary test surface
//! for cognition-language.

use cognition_language::{ChatMlTemplate, ChatTemplate, PlainTemplate, TemplateError};
use cognition_llm::{Content, MediaRef, Message, Role, ToolResult};

// ── Shared fixtures ────────────────────────────────────────

fn sys_user_pair() -> Vec<Message> {
    vec![
        Message::text(Role::System, "You are a helpful assistant."),
        Message::text(Role::User, "What is WebAssembly?"),
    ]
}

fn image_message() -> Message {
    Message {
        role: Role::User,
        content: vec![Content::Image(MediaRef {
            tri: "tg:image/x/y@sha256:aaa".into(),
            media_type: "image/png".into(),
        })],
    }
}

// ── ChatML shape ───────────────────────────────────────────

#[test]
fn chatml_renders_system_user_pair_with_generation_prompt() {
    let out = ChatMlTemplate::new()
        .render(&sys_user_pair(), true)
        .unwrap();

    assert_eq!(
        out,
        concat!(
            "<|im_start|>system\n",
            "You are a helpful assistant.<|im_end|>\n",
            "<|im_start|>user\n",
            "What is WebAssembly?<|im_end|>\n",
            "<|im_start|>assistant\n"
        )
    );
}

#[test]
fn chatml_omits_generation_prompt_when_asked() {
    let out = ChatMlTemplate::new()
        .render(&sys_user_pair(), false)
        .unwrap();
    // Last chunk must be the user's <|im_end|>\n, NOT the
    // assistant opener.
    assert!(out.ends_with("<|im_end|>\n"), "got:\n{out}");
    assert!(!out.contains("<|im_start|>assistant"));
}

#[test]
fn chatml_maps_developer_role_to_system() {
    let msgs = vec![
        Message::text(Role::Developer, "internal instructions"),
        Message::text(Role::User, "hi"),
    ];
    let out = ChatMlTemplate::new().render(&msgs, false).unwrap();
    // Developer collapses to "system" — no separate role token
    // in ChatML.
    assert!(out.starts_with("<|im_start|>system\ninternal instructions"));
}

#[test]
fn chatml_rejects_image_content() {
    let msgs = vec![image_message()];
    let err = ChatMlTemplate::new().render(&msgs, true).unwrap_err();
    match err {
        TemplateError::UnsupportedContent { index: 0, variant: "image" } => {}
        other => panic!("expected UnsupportedContent(image), got {other:?}"),
    }
}

#[test]
fn chatml_rejects_empty_message_list() {
    let err = ChatMlTemplate::new().render(&[], true).unwrap_err();
    assert_eq!(err, TemplateError::EmptyMessages);
}

#[test]
fn chatml_concatenates_multi_text_content() {
    let msg = Message {
        role: Role::User,
        content: vec![
            Content::Text("hello ".into()),
            Content::Text("world".into()),
        ],
    };
    let out = ChatMlTemplate::new().render(&[msg], false).unwrap();
    assert!(out.contains("hello world"));
}

#[test]
fn chatml_tool_result_renders_inline() {
    let msg = Message {
        role: Role::Tool,
        content: vec![Content::ToolResult(ToolResult {
            name: "terminology.lookup".into(),
            payload: b"{\"term\":\"WASM\"}".to_vec(),
            payload_media_type: "application/json".into(),
        })],
    };
    let out = ChatMlTemplate::new().render(&[msg], false).unwrap();
    assert!(
        out.contains("[tool-result terminology.lookup"),
        "got:\n{out}"
    );
    assert!(out.contains("application/json"));
}

// ── Plain shape ────────────────────────────────────────────

#[test]
fn plain_renders_system_user_pair_with_generation_prompt() {
    let out = PlainTemplate::new()
        .render(&sys_user_pair(), true)
        .unwrap();
    assert_eq!(
        out,
        concat!(
            "System: You are a helpful assistant.\n",
            "User: What is WebAssembly?\n",
            "Assistant: "
        )
    );
}

#[test]
fn plain_omits_generation_prompt() {
    let out = PlainTemplate::new()
        .render(&sys_user_pair(), false)
        .unwrap();
    assert!(!out.contains("Assistant:"));
}

#[test]
fn plain_rejects_image_content() {
    let err = PlainTemplate::new()
        .render(&[image_message()], true)
        .unwrap_err();
    matches!(err, TemplateError::UnsupportedContent { .. })
        .then_some(())
        .expect("plain also rejects image content");
}

// ── Shared shape: id + Debug ───────────────────────────────

#[test]
fn templates_have_stable_ids() {
    assert_eq!(ChatMlTemplate::new().id(), "chatml");
    assert_eq!(PlainTemplate::new().id(), "plain");
}

#[test]
fn chat_template_trait_object_dispatches() {
    // The chat demo will hold `Box<dyn ChatTemplate>` — verify
    // dispatch works.
    let templates: Vec<Box<dyn ChatTemplate>> = vec![
        Box::new(ChatMlTemplate::new()),
        Box::new(PlainTemplate::new()),
    ];
    for t in &templates {
        let out = t.render(&sys_user_pair(), true).unwrap();
        assert!(!out.is_empty(), "template {} produced empty", t.id());
    }
}
