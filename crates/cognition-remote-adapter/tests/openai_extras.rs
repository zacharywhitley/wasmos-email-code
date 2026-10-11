//! End-to-end tests that verify `OpenAiTransport::with_extra_header`
//! + `with_extra_body` actually reach the wire on the
//! /v1/chat/completions POST.

#![cfg(feature = "openai")]

use cognition_llm::{GenerationOptions, Message, Role};
use cognition_remote_adapter::openai::OpenAiTransport;
use cognition_remote_adapter::transport::Transport;
use httpmock::prelude::*;
use serde_json::json;

fn mock_chat_success(server: &MockServer) -> httpmock::Mock<'_> {
    server.mock(|when, then| {
        when.method(POST).path("/v1/chat/completions");
        then.status(200).json_body(json!({
            "id": "chatcmpl-test",
            "object": "chat.completion",
            "created": 0,
            "model": "test-model",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "hi" },
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 3, "completion_tokens": 1, "total_tokens": 4}
        }));
    })
}

#[test]
fn extra_headers_reach_wire() {
    let server = MockServer::start();
    let mock = mock_chat_success(&server);

    let t = OpenAiTransport::new(server.base_url())
        .with_api_key("sk-abc")
        .with_extra_header("HTTP-Referer", "https://myapp.example")
        .with_extra_header("X-Title", "MyApp");
    let msgs = vec![Message::text(Role::User, "hi")];
    let _events = t
        .generate("test-model", &msgs, &GenerationOptions::default())
        .expect("generate");
    // Verify all three headers on the recorded request.
    let received = mock.hits();
    assert_eq!(received, 1);
    // httpmock captures headers via the Then/When matching
    // — build a stronger assertion via a dedicated when clause:
    let server2 = MockServer::start();
    let strict_mock = server2.mock(|when, then| {
        when.method(POST)
            .path("/v1/chat/completions")
            .header("Authorization", "Bearer sk-abc")
            .header("HTTP-Referer", "https://myapp.example")
            .header("X-Title", "MyApp");
        then.status(200).json_body(json!({
            "id": "x", "object": "chat.completion", "created": 0, "model": "m",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "ok" },
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        }));
    });
    let t2 = OpenAiTransport::new(server2.base_url())
        .with_api_key("sk-abc")
        .with_extra_header("HTTP-Referer", "https://myapp.example")
        .with_extra_header("X-Title", "MyApp");
    let _events = t2
        .generate("m", &msgs, &GenerationOptions::default())
        .expect("generate with strict header match");
    strict_mock.assert();
}

#[test]
fn extra_body_reaches_wire() {
    let server = MockServer::start();
    let mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/chat/completions")
            .json_body_partial(json!({
                "provider": { "allow": ["Anthropic"] },
                "models": ["anthropic/claude-3.5-sonnet", "openai/gpt-4o"]
            }).to_string());
        then.status(200).json_body(json!({
            "id": "x", "object": "chat.completion", "created": 0, "model": "m",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "ok" },
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        }));
    });

    let t = OpenAiTransport::new(server.base_url())
        .with_extra_body(json!({
            "provider": {"allow": ["Anthropic"]},
            "models": ["anthropic/claude-3.5-sonnet", "openai/gpt-4o"]
        }));
    let msgs = vec![Message::text(Role::User, "hi")];
    let _events = t
        .generate("m", &msgs, &GenerationOptions::default())
        .expect("generate with extra body");
    mock.assert();
}

#[test]
fn without_extras_wire_shape_unchanged() {
    // Regression: an OpenAiTransport without extra headers /
    // body must NOT emit any of them. Verifies the extras are
    // purely opt-in.
    let server = MockServer::start();
    let mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/chat/completions")
            .matches(|req| {
                let headers = req.headers.as_ref();
                match headers {
                    Some(h) => {
                        !h.iter().any(|(k, _)| k.eq_ignore_ascii_case("HTTP-Referer"))
                            && !h.iter().any(|(k, _)| k.eq_ignore_ascii_case("X-Title"))
                    }
                    None => true,
                }
            });
        then.status(200).json_body(json!({
            "id": "x", "object": "chat.completion", "created": 0, "model": "m",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "ok" },
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        }));
    });

    let t = OpenAiTransport::new(server.base_url()).with_api_key("sk");
    let msgs = vec![Message::text(Role::User, "hi")];
    let _events = t
        .generate("m", &msgs, &GenerationOptions::default())
        .expect("generate");
    mock.assert();
}
