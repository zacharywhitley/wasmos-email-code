//! Integration coverage for `select_and_render_chat_template`
//! — the application-layer template picker the
//! `cognition-ggml-adapter` chat example wraps around
//! `resolve_template_source` + the blessed template renderers.
//!
//! Every path is exercised without touching a real model.  The
//! §17 Jinja delegate — normally `EngineModel::apply_chat_template`
//! bridging into llama.cpp — is stubbed with a closure so the
//! test controls the returned string.  A test that expects no
//! Jinja rendering passes a delegate that panics on invocation
//! (regression fence against silent path changes).

use cognition_language::{
    extract_gguf_chat_template, extract_hf_chat_template, resolve_template_source,
    select_and_render_chat_template, TemplateSource,
};
use cognition_llm::{Message, Role};

// ── Shared fixtures ────────────────────────────────────────

fn sys_user_pair() -> Vec<Message> {
    vec![
        Message::text(Role::System, "You are helpful."),
        Message::text(Role::User, "Hi."),
    ]
}

/// A Jinja-delegate stub that must NEVER be invoked — any test
/// picking a non-artifact path passes this so we get a panic
/// instead of a silent path drift.
fn no_jinja(
    _jinja: &str,
    _messages: &[Message],
    _add_generation_prompt: bool,
) -> Result<String, String> {
    unreachable!("select_and_render_chat_template invoked the Jinja delegate on a non-artifact path")
}

// ── explicit modes ─────────────────────────────────────────

#[test]
fn chatml_mode_renders_via_blessed_chatml_template() {
    let msgs = sys_user_pair();
    let out = select_and_render_chat_template("chatml", &msgs, "", None, no_jinja).unwrap();
    assert_eq!(out.label, "chatml");
    // ChatML renders as `<|im_start|>role\ncontent<|im_end|>\n`
    // repeated per message + the trailing generation prompt.
    assert!(out.rendered.contains("<|im_start|>system"));
    assert!(out.rendered.contains("<|im_start|>user"));
    assert!(out.rendered.contains("<|im_end|>"));
    // The trailing generation-prompt marker.
    assert!(out.rendered.ends_with("<|im_start|>assistant\n"));
}

#[test]
fn plain_mode_renders_via_plain_template() {
    let msgs = sys_user_pair();
    let out = select_and_render_chat_template("plain", &msgs, "", None, no_jinja).unwrap();
    assert_eq!(out.label, "plain");
    // Plain template is a bare role: content newline join;
    // no ChatML markers.
    assert!(!out.rendered.contains("<|im_start|>"));
    assert!(out.rendered.to_lowercase().contains("hi."));
}

#[test]
fn raw_mode_passes_the_raw_prompt_through_unchanged() {
    let out = select_and_render_chat_template(
        "raw",
        &sys_user_pair(),
        "The capital of France is",
        None,
        no_jinja,
    )
    .unwrap();
    assert_eq!(out.label, "raw");
    assert_eq!(out.rendered, "The capital of France is");
}

#[test]
fn unknown_mode_returns_error_naming_the_bad_value() {
    let err = select_and_render_chat_template(
        "not-a-mode",
        &sys_user_pair(),
        "",
        None,
        no_jinja,
    )
    .unwrap_err();
    assert!(
        err.contains("not-a-mode"),
        "error should name the bad value: {err}",
    );
}

// ── auto mode ──────────────────────────────────────────────

#[test]
fn auto_mode_falls_back_to_chatml_when_no_artifact_jinja() {
    // No artifact_jinja → the only candidate is the ChatML
    // engine fallback → the ChatML renderer runs locally.
    let out =
        select_and_render_chat_template("auto", &sys_user_pair(), "", None, no_jinja).unwrap();
    assert_eq!(out.label, "auto→chatml");
    assert!(out.rendered.contains("<|im_start|>system"));
    assert!(out.rendered.ends_with("<|im_start|>assistant\n"));
}

#[test]
fn auto_mode_delegates_to_jinja_when_artifact_ships_a_template() {
    // With artifact_jinja set, the §17 precedence chain picks
    // it over the engine fallback (artifact_metadata priority 2
    // beats engine_fallback priority 3).  The delegate returns
    // whatever it likes — we capture that verbatim.
    let msgs = sys_user_pair();
    let seen: std::cell::RefCell<Option<(String, Vec<Message>, bool)>> =
        std::cell::RefCell::new(None);
    let jinja_source = "{{ '### FROM_JINJA###' }}";
    let out = select_and_render_chat_template(
        "auto",
        &msgs,
        "",
        Some(jinja_source),
        |jinja, messages, add_gen| {
            *seen.borrow_mut() =
                Some((jinja.to_string(), messages.to_vec(), add_gen));
            Ok("---rendered-by-delegate---".to_string())
        },
    )
    .unwrap();
    assert_eq!(out.label, "auto→artifact-jinja");
    assert_eq!(out.rendered, "---rendered-by-delegate---");

    // The delegate saw exactly what we passed in — no
    // silent mutation of Jinja source or message list, and
    // add_generation_prompt is `true` (chat use case).
    let (saw_jinja, saw_msgs, saw_add_gen) = seen.into_inner().unwrap();
    assert_eq!(saw_jinja, jinja_source);
    assert_eq!(saw_msgs, msgs);
    assert!(saw_add_gen, "chat rendering should pass add_generation_prompt=true");
}

#[test]
fn auto_mode_surfaces_jinja_delegate_errors() {
    // A failing Jinja delegate must bubble up rather than
    // silently falling through to ChatML — the caller wanted
    // the artifact template and got an authoring error.
    let err = select_and_render_chat_template(
        "auto",
        &sys_user_pair(),
        "",
        Some("{{ broken }}"),
        |_, _, _| Err("simulated jinja compile error".to_string()),
    )
    .unwrap_err();
    assert!(
        err.contains("jinja"),
        "error should mention the Jinja path: {err}",
    );
    assert!(
        err.contains("simulated jinja compile error"),
        "underlying delegate error must propagate: {err}",
    );
}

#[test]
fn empty_artifact_jinja_string_still_counts_as_a_candidate() {
    // An artifact with an EMPTY chat_template still counts as a
    // candidate (the field exists — the artifact just doesn't
    // populate it).  Priority still wins over the engine fallback.
    // The delegate's error surfaces verbatim.
    let err = select_and_render_chat_template(
        "auto",
        &sys_user_pair(),
        "",
        Some(""),
        |_, _, _| Err("empty jinja is malformed".to_string()),
    )
    .unwrap_err();
    assert!(err.contains("empty jinja is malformed"), "got: {err}");
}

// ── End-to-end: extract → resolve → render ─────────────────
//
// The chat example's real-world flow reads a chat_template
// from GGUF metadata (or HF tokenizer_config.json), feeds it
// through resolve_template_source alongside an engine fallback,
// then hands the winner to select_and_render_chat_template.
// The tests below smoke that composed pipeline without an
// actual model on hand.

/// Minimal synthetic GGUF blob with a single `tokenizer.chat_template`
/// entry — mirrors the `synth_gguf` helper in the crate's own
/// unit tests but reproduced here to keep the integration
/// suite self-contained.
fn synth_gguf(key: &str, value: &str) -> Vec<u8> {
    const GGUF_TYPE_STRING: u32 = 8;
    let mut out = Vec::new();
    out.extend_from_slice(b"GGUF");
    out.extend_from_slice(&3u32.to_le_bytes()); // version
    out.extend_from_slice(&0u64.to_le_bytes()); // tensor_count
    out.extend_from_slice(&1u64.to_le_bytes()); // kv_count
    out.extend_from_slice(&(key.len() as u64).to_le_bytes());
    out.extend_from_slice(key.as_bytes());
    out.extend_from_slice(&GGUF_TYPE_STRING.to_le_bytes());
    out.extend_from_slice(&(value.len() as u64).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
    out
}

#[test]
fn gguf_extraction_composes_into_auto_mode() {
    // A GGUF whose metadata carries a chat_template feeds an
    // ArtifactMetadata source into `auto` mode.  The resolver
    // picks it over the ChatML engine fallback (priority 2 vs.
    // 3), and select_and_render's Jinja delegate rendering path
    // receives the extracted Jinja verbatim.
    let jinja = "{% for m in messages %}<<{{ m.role }}: {{ m.content }}>>{% endfor %}";
    let gguf = synth_gguf("tokenizer.chat_template", jinja);
    let extracted =
        extract_gguf_chat_template(&gguf).unwrap().expect("template should extract");
    assert_eq!(extracted, jinja);

    let out = select_and_render_chat_template(
        "auto",
        &sys_user_pair(),
        "",
        Some(&extracted),
        |seen_jinja, _msgs, _add_gen| {
            assert_eq!(seen_jinja, jinja, "delegate received the extracted Jinja verbatim");
            Ok("--rendered-with-gguf-jinja--".to_string())
        },
    )
    .unwrap();
    assert_eq!(out.label, "auto→artifact-jinja");
    assert_eq!(out.rendered, "--rendered-with-gguf-jinja--");
}

#[test]
fn hf_extraction_string_form_composes_into_auto_mode() {
    // HF tokenizer_config.json with a string `chat_template`
    // feeds identically into the auto path.
    let jinja = "{{ messages[-1].content }}";
    let cfg = serde_json::json!({
        "chat_template": jinja,
        "model_type": "llama"
    })
    .to_string();
    let extracted = extract_hf_chat_template(&cfg).unwrap().expect("template extracts");
    assert_eq!(extracted, jinja);

    let out = select_and_render_chat_template(
        "auto",
        &sys_user_pair(),
        "",
        Some(&extracted),
        |seen, _, _| {
            assert_eq!(seen, jinja);
            Ok("--rendered-with-hf-string-jinja--".to_string())
        },
    )
    .unwrap();
    assert_eq!(out.label, "auto→artifact-jinja");
    assert_eq!(out.rendered, "--rendered-with-hf-string-jinja--");
}

#[test]
fn hf_extraction_array_form_picks_default_entry() {
    // HF supports `chat_template` as an array of named
    // {name, template} entries.  Pipeline picks the "default"
    // one.
    let default_jinja = "{{ 'PICKED-DEFAULT' }}";
    let cfg = serde_json::json!({
        "chat_template": [
            {"name": "tool_use", "template": "{{ 'WRONG-tool_use' }}"},
            {"name": "default",  "template": default_jinja},
            {"name": "rag",      "template": "{{ 'WRONG-rag' }}"}
        ]
    })
    .to_string();
    let extracted = extract_hf_chat_template(&cfg).unwrap().expect("array form extracts");
    assert_eq!(extracted, default_jinja);

    // Confirm it feeds cleanly into the composed flow.
    let out = select_and_render_chat_template(
        "auto",
        &sys_user_pair(),
        "",
        Some(&extracted),
        |_, _, _| Ok("--array-default-rendered--".to_string()),
    )
    .unwrap();
    assert_eq!(out.rendered, "--array-default-rendered--");
}

#[test]
fn no_extractable_template_falls_back_to_chatml() {
    // GGUF with no chat_template key — extraction returns
    // None; the composed flow enters `auto` without an
    // ArtifactMetadata source, so the ChatML engine fallback
    // wins.
    let gguf = synth_gguf("some.other.key", "unrelated");
    assert_eq!(extract_gguf_chat_template(&gguf).unwrap(), None);

    // No artifact_jinja supplied — the fallback path renders
    // locally.  Delegate must NOT fire.
    let out = select_and_render_chat_template("auto", &sys_user_pair(), "", None, no_jinja)
        .unwrap();
    assert_eq!(out.label, "auto→chatml");
    assert!(out.rendered.contains("<|im_start|>system"));
}

#[test]
fn blessed_source_beats_extracted_artifact_in_full_precedence_chain() {
    // A real caller might supply Blessed / VerifiedMetadata /
    // Inline sources alongside the extracted artifact — those
    // beat the ArtifactMetadata source in the priority order.
    // resolve_template_source is the seam that enforces this.
    let extracted = "{{ 'from-gguf' }}";
    let candidates = vec![
        TemplateSource::EngineFallback { name: "chatml".into() },
        TemplateSource::ArtifactMetadata { jinja: extracted.into() },
        TemplateSource::Blessed { name: "explicit-override".into() },
    ];
    let winner = resolve_template_source(&candidates).unwrap();
    match winner {
        TemplateSource::Blessed { name } => assert_eq!(name, "explicit-override"),
        other => panic!("expected Blessed to win, got: {other:?}"),
    }
}
