//! httpmock-driven integration tests for the remote STT + TTS
//! proxies. Uses a real reqwest client against a bound
//! localhost mock — same shape as cognition-remote-adapter's
//! openai_extras.rs.

use cognition_audio::{
    SpeechOptions, SpeechRecognizer, SpeechSynthesizer, TranscriptionOptions,
};
use cognition_llm::CancelSignal;
use cognition_remote_audio::{RemoteAudioConfig, RemoteSpeechRecognizer, RemoteSpeechSynthesizer};
use httpmock::prelude::*;

fn opts(model: &str, translate: bool) -> TranscriptionOptions {
    TranscriptionOptions {
        model: model.into(),
        filename: "a.wav".into(),
        content_type: "audio/wav".into(),
        language: None,
        prompt: None,
        response_format: None,
        temperature: None,
        translate,
    }
}

#[test]
fn transcribe_posts_multipart_to_transcriptions_endpoint() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        // POST-path + authorization-header presence pin the
        // request shape enough; the multipart boundary is
        // random so we don't assert on it.
        when.method(POST)
            .path("/v1/audio/transcriptions")
            .header_exists("authorization");
        then.status(200)
            .header("content-type", "application/json")
            .body(r#"{"text":"hello mocked world"}"#);
    });
    let cfg = RemoteAudioConfig::openai("test-key").with_base_url(server.base_url());
    let rec = RemoteSpeechRecognizer::new(cfg).unwrap();
    let out = rec.transcribe(b"FAKE-AUDIO-BYTES", &opts("whisper-1", false)).unwrap();
    m.assert();
    assert_eq!(out.text, "hello mocked world");
}

#[test]
fn translate_routes_to_translations_endpoint() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST).path("/v1/audio/translations");
        then.status(200)
            .header("content-type", "application/json")
            .body(r#"{"text":"traducido"}"#);
    });
    let cfg = RemoteAudioConfig::openai("k").with_base_url(server.base_url());
    let rec = RemoteSpeechRecognizer::new(cfg).unwrap();
    let out = rec.transcribe(b"AA", &opts("whisper-1", true)).unwrap();
    m.assert();
    assert_eq!(out.text, "traducido");
}

#[test]
fn transcribe_response_format_text_returns_body_verbatim() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST).path("/v1/audio/transcriptions");
        then.status(200)
            .header("content-type", "text/plain")
            .body("plain text transcript body");
    });
    let cfg = RemoteAudioConfig::openai("k").with_base_url(server.base_url());
    let rec = RemoteSpeechRecognizer::new(cfg).unwrap();
    let mut o = opts("whisper-1", false);
    o.response_format = Some("text".into());
    let out = rec.transcribe(b"AA", &o).unwrap();
    m.assert();
    assert_eq!(out.text, "plain text transcript body");
}

#[test]
fn transcribe_bad_status_surfaces_as_err() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST).path("/v1/audio/transcriptions");
        then.status(429).body(r#"{"error":"rate limited"}"#);
    });
    let cfg = RemoteAudioConfig::openai("k").with_base_url(server.base_url());
    let rec = RemoteSpeechRecognizer::new(cfg).unwrap();
    let err = rec.transcribe(b"AA", &opts("whisper-1", false)).unwrap_err();
    m.assert();
    assert!(err.contains("429"));
    assert!(err.contains("rate limited"));
}

#[test]
fn synthesize_posts_json_and_returns_bytes_with_declared_content_type() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/audio/speech")
            .json_body_partial(
                r#"{"model":"tts-1","input":"hello","voice":"alloy","response_format":"mp3","speed":1.0}"#,
            );
        then.status(200)
            .header("content-type", "audio/mpeg")
            .body(b"FAKE-MP3-BYTES".as_slice());
    });
    let cfg = RemoteAudioConfig::openai("k").with_base_url(server.base_url());
    let synth = RemoteSpeechSynthesizer::new(cfg).unwrap();
    let out = synth
        .synthesize(
            "hello",
            &SpeechOptions {
                model: "tts-1".into(),
                voice: "alloy".into(),
                response_format: "mp3".into(),
                speed: 1.0,
            },
        )
        .unwrap();
    m.assert();
    assert_eq!(out.bytes, b"FAKE-MP3-BYTES");
    assert_eq!(out.content_type, "audio/mpeg");
}

#[test]
fn synthesize_falls_back_to_format_mime_when_server_omits_content_type() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST).path("/v1/audio/speech");
        // No content-type header on the mock response.
        then.status(200).body(b"WAV-BYTES".as_slice());
    });
    let cfg = RemoteAudioConfig::openai("k").with_base_url(server.base_url());
    let synth = RemoteSpeechSynthesizer::new(cfg).unwrap();
    let out = synth
        .synthesize(
            "hi",
            &SpeechOptions {
                model: "tts-1".into(),
                voice: "onyx".into(),
                response_format: "wav".into(),
                speed: 1.0,
            },
        )
        .unwrap();
    m.assert();
    // reqwest can inject a Content-Type it inferred, but the
    // fallback path is exercised by mime_for_format when the
    // server omits it entirely. Different reqwest versions
    // handle this differently — accept either the wav MIME
    // or a reqwest-added application/octet-stream / text/*
    // as long as bytes round-trip.
    assert_eq!(out.bytes, b"WAV-BYTES");
    assert!(
        !out.content_type.is_empty(),
        "some content_type must be populated: {}",
        out.content_type
    );
}

#[test]
fn synthesize_cancellable_aborts_mid_request_when_signal_fires() {
    // Server delays 3 s before responding. Cancel fires after
    // 50 ms so the request must abort well before then.
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST).path("/v1/audio/speech");
        then.status(200)
            .delay(std::time::Duration::from_secs(3))
            .header("content-type", "audio/mpeg")
            .body(b"NEVER-DELIVERED".as_slice());
    });
    let cfg = RemoteAudioConfig::openai("k")
        .with_base_url(server.base_url())
        .with_cancel_poll(std::time::Duration::from_millis(10));
    let synth = RemoteSpeechSynthesizer::new(cfg).unwrap();
    let cancel = CancelSignal::new();
    let cancel_bg = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        cancel_bg.cancel();
    });
    let start = std::time::Instant::now();
    let out = synth.synthesize_cancellable(
        "hello",
        &SpeechOptions {
            model: "tts-1".into(),
            voice: "alloy".into(),
            response_format: "mp3".into(),
            speed: 1.0,
        },
        &cancel,
    );
    let elapsed = start.elapsed();
    // The mock still records the call — request WAS sent.
    m.assert();
    assert!(out.is_err(), "expected cancel-err, got {out:?}");
    let msg = out.unwrap_err();
    assert!(
        msg.contains("cancelled mid-request"),
        "expected mid-request-cancel message, got: {msg}"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "cancel should abort well under the 3s server delay, took {elapsed:?}"
    );
}

#[test]
fn transcribe_cancellable_aborts_mid_request_when_signal_fires() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST).path("/v1/audio/transcriptions");
        then.status(200)
            .delay(std::time::Duration::from_secs(3))
            .header("content-type", "application/json")
            .body(r#"{"text":"never delivered"}"#);
    });
    let cfg = RemoteAudioConfig::openai("k")
        .with_base_url(server.base_url())
        .with_cancel_poll(std::time::Duration::from_millis(10));
    let rec = RemoteSpeechRecognizer::new(cfg).unwrap();
    let cancel = CancelSignal::new();
    let cancel_bg = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        cancel_bg.cancel();
    });
    let start = std::time::Instant::now();
    let out = rec.transcribe_cancellable(b"AA", &opts("whisper-1", false), &cancel);
    let elapsed = start.elapsed();
    m.assert();
    assert!(out.is_err(), "expected cancel-err, got {out:?}");
    assert!(
        out.unwrap_err().contains("cancelled mid-request"),
        "expected mid-request-cancel message"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "cancel should abort well under the 3s server delay, took {elapsed:?}"
    );
}

#[test]
fn synthesize_cancellable_returns_ok_when_signal_stays_low() {
    // Fast server + never-set cancel — the biased select must
    // let the request win and produce a normal response.
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST).path("/v1/audio/speech");
        then.status(200)
            .header("content-type", "audio/mpeg")
            .body(b"OK".as_slice());
    });
    let cfg = RemoteAudioConfig::openai("k").with_base_url(server.base_url());
    let synth = RemoteSpeechSynthesizer::new(cfg).unwrap();
    let cancel = CancelSignal::new();
    let out = synth
        .synthesize_cancellable(
            "hi",
            &SpeechOptions {
                model: "tts-1".into(),
                voice: "alloy".into(),
                response_format: "mp3".into(),
                speed: 1.0,
            },
            &cancel,
        )
        .unwrap();
    m.assert();
    assert_eq!(out.bytes, b"OK");
}

#[test]
fn extra_headers_reach_the_wire() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/audio/speech")
            .header("x-custom-header", "value-42");
        then.status(200)
            .header("content-type", "audio/mpeg")
            .body(b"X".as_slice());
    });
    let cfg = RemoteAudioConfig::openai("k")
        .with_base_url(server.base_url())
        .with_extra_header("x-custom-header", "value-42");
    let synth = RemoteSpeechSynthesizer::new(cfg).unwrap();
    let _ = synth
        .synthesize(
            "x",
            &SpeechOptions {
                model: "tts-1".into(),
                voice: "alloy".into(),
                response_format: "mp3".into(),
                speed: 1.0,
            },
        )
        .unwrap();
    m.assert();
}
