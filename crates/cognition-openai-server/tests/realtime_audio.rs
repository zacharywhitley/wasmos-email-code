//! Realtime STT wiring — input_audio_buffer.append/commit +
//! SpeechRecognizer integration.

use std::net::SocketAddr;
use std::sync::Arc;

use base64::Engine as _;
use cognition_language::PlainTemplate;
use cognition_llm::{
    engine::{EngineModel, Generation, Session},
    error::{EngineError, GenerationError},
    types::{
        FinishReason, GenerationEvent, GenerationOptions, MemoryInfo, Message, SessionOptions,
        SessionStats, TextEvent, TokenizerRef,
    },
};
use cognition_openai_server::{
    router, ServerState, SpeechOptions, SpeechRecognizer, SpeechSynthesizer, SynthesizedAudio,
    TranscriptionOptions, TranscriptionResponse,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMsg;

/// Records the audio bytes and options it was called with,
/// returns a fixed transcript.
#[derive(Debug)]
struct SpyRecognizer {
    last_audio_len: Arc<std::sync::Mutex<Option<usize>>>,
    last_content_type: Arc<std::sync::Mutex<Option<String>>>,
    transcript: String,
}

impl SpeechRecognizer for SpyRecognizer {
    fn transcribe(
        &self,
        audio: &[u8],
        opts: &TranscriptionOptions,
    ) -> Result<TranscriptionResponse, String> {
        *self.last_audio_len.lock().unwrap() = Some(audio.len());
        *self.last_content_type.lock().unwrap() = Some(opts.content_type.clone());
        Ok(TranscriptionResponse {
            text: self.transcript.clone(),
        })
    }
}

/// Minimal engine that echoes back "ack:" + user text so
/// tests can prove the transcript actually reached the model
/// on the follow-up response.create.
#[derive(Debug)]
struct EchoModel;

impl EngineModel for EchoModel {
    fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        Ok(Box::new(EchoSession))
    }
    fn memory_usage(&self) -> MemoryInfo {
        MemoryInfo::default()
    }
    fn tokenizer_ref(&self) -> TokenizerRef {
        TokenizerRef {
            tri: "tg:tokenizer/echo@0".into(),
        }
    }
}

#[derive(Debug)]
struct EchoSession;

impl Session for EchoSession {
    fn generate(
        &mut self,
        msgs: &[Message],
        _opts: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        use cognition_llm::types::Content;
        // Concatenate everything the model was handed so the
        // test can find the transcript embedded in it. Real
        // engines would use their sampler; this is just a
        // spy for the input plumbing.
        let mut echoed = String::new();
        for m in msgs {
            for c in &m.content {
                if let Content::Text(s) = c {
                    echoed.push_str(s);
                }
            }
        }
        Ok(Box::new(EchoGeneration {
            events: vec![
                GenerationEvent::Text(TextEvent {
                    text: format!("ack:{echoed}"),
                }),
                GenerationEvent::Finish(FinishReason::Stop),
            ],
            cursor: 0,
        }))
    }
    fn reset(&mut self) {}
    fn stats(&self) -> SessionStats {
        SessionStats::default()
    }
}

#[derive(Debug)]
struct EchoGeneration {
    events: Vec<GenerationEvent>,
    cursor: usize,
}

impl Generation for EchoGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        let out = self.events.get(self.cursor).cloned();
        self.cursor += 1;
        Ok(out)
    }
    fn cancel(&mut self) {}
}

fn state_with_stt_and_model(
    model_name: &str,
    transcript: &str,
) -> (
    Arc<ServerState>,
    Arc<std::sync::Mutex<Option<usize>>>,
    Arc<std::sync::Mutex<Option<String>>>,
) {
    let last_audio_len = Arc::new(std::sync::Mutex::new(None));
    let last_ct = Arc::new(std::sync::Mutex::new(None));
    let spy = Arc::new(SpyRecognizer {
        last_audio_len: Arc::clone(&last_audio_len),
        last_content_type: Arc::clone(&last_ct),
        transcript: transcript.into(),
    });
    let mut state = ServerState::new().with_speech_recognizer(spy);
    state.add_model(model_name, Box::new(EchoModel), Arc::new(PlainTemplate::default()));
    (Arc::new(state), last_audio_len, last_ct)
}

async fn spawn(state: Arc<ServerState>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

async fn ws_connect(
    addr: SocketAddr,
    model: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let url = format!("ws://{addr}/v1/realtime?model={model}");
    let (s, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    s
}

async fn recv_json(
    s: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Value {
    loop {
        let m = s.next().await.expect("stream").expect("ws");
        if let WsMsg::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

async fn send_json(
    s: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    v: Value,
) {
    s.send(WsMsg::Text(serde_json::to_string(&v).unwrap()))
        .await
        .unwrap();
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

// ── Tests ──────────────────────────────────────────────────

#[tokio::test]
async fn audio_append_then_commit_transcribes_and_pushes_user_item() {
    let (state, audio_len_slot, ct_slot) =
        state_with_stt_and_model("m1", "hello from audio");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m1").await;
    let _created = recv_json(&mut s).await;

    // Set input_audio_format so the option flows through to
    // the transcribe call.
    send_json(
        &mut s,
        serde_json::json!({
            "type": "session.update",
            "session": {"input_audio_format": "pcm16"},
        }),
    )
    .await;
    let _ = recv_json(&mut s).await; // session.updated

    // Two append frames + a commit.
    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"AAAA")}),
    )
    .await;
    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"BBBB")}),
    )
    .await;
    send_json(&mut s, serde_json::json!({"type": "input_audio_buffer.commit"})).await;

    // Expect conversation.item.created + transcription.completed
    // events (order not strictly specified in scaffold — accept
    // either).
    let mut saw_created = false;
    let mut saw_transcription = false;
    for _ in 0..8 {
        let ev = recv_json(&mut s).await;
        match ev["type"].as_str().unwrap() {
            "conversation.item.created" => {
                saw_created = true;
                assert_eq!(ev["item"]["role"], "user");
                let text = ev["item"]["content"][0]["text"].as_str().unwrap();
                assert_eq!(text, "hello from audio");
            }
            "conversation.item.input_audio_transcription.completed" => {
                saw_transcription = true;
                assert_eq!(ev["transcript"], "hello from audio");
            }
            other => panic!("unexpected event {other}: {ev}"),
        }
        if saw_created && saw_transcription {
            break;
        }
    }
    assert!(saw_created && saw_transcription);
    // 4 + 4 bytes of raw audio decoded from base64.
    assert_eq!(*audio_len_slot.lock().unwrap(), Some(8));
    assert_eq!(
        ct_slot.lock().unwrap().as_deref(),
        Some("pcm16"),
        "content_type should mirror session.input_audio_format"
    );

    // Now fire response.create and verify the transcript
    // reached the model as a user turn — EchoModel returns
    // "ack:<all input text>".
    send_json(&mut s, serde_json::json!({"type": "response.create"})).await;
    let mut done = false;
    let mut ack_text: Option<String> = None;
    for _ in 0..16 {
        let ev = recv_json(&mut s).await;
        match ev["type"].as_str().unwrap() {
            "response.created" => continue,
            "response.text.delta" => {
                ack_text
                    .get_or_insert_with(String::new)
                    .push_str(ev["delta"].as_str().unwrap());
            }
            "response.text.done" => {}
            "response.done" => {
                done = true;
                break;
            }
            _ => {}
        }
    }
    assert!(done);
    let ack = ack_text.unwrap_or_default();
    assert!(
        ack.contains("hello from audio"),
        "model didn't see transcript: {ack:?}"
    );
    assert!(ack.starts_with("ack:"));
}

#[tokio::test]
async fn audio_append_with_no_recognizer_is_silent_success() {
    // No SpeechRecognizer registered — the append path
    // should skip decode entirely (no ws frame back, no
    // buffer growth) and commit does nothing.
    let mut state = ServerState::new();
    state.add_model("m1", Box::new(EchoModel), Arc::new(PlainTemplate::default()));
    let addr = spawn(Arc::new(state)).await;
    let mut s = ws_connect(addr, "m1").await;
    let _created = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"AAAA")}),
    )
    .await;
    send_json(&mut s, serde_json::json!({"type": "input_audio_buffer.commit"})).await;

    // Nothing to receive — send a session.update afterwards
    // and confirm THAT reply lands next (proves the audio
    // frames didn't queue anything).
    send_json(
        &mut s,
        serde_json::json!({"type": "session.update", "session": {"voice": "alloy"}}),
    )
    .await;
    let ev = recv_json(&mut s).await;
    assert_eq!(ev["type"], "session.updated");
    assert_eq!(ev["session"]["voice"], "alloy");
}

#[tokio::test]
async fn audio_commit_with_empty_buffer_returns_error() {
    // Recognizer present but no append frames — commit
    // should surface a targeted error rather than call
    // transcribe with empty bytes.
    let (state, _, _) = state_with_stt_and_model("m1", "x");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m1").await;
    let _created = recv_json(&mut s).await;

    send_json(&mut s, serde_json::json!({"type": "input_audio_buffer.commit"})).await;
    let ev = recv_json(&mut s).await;
    assert_eq!(ev["type"], "error");
    assert!(ev["error"]["message"]
        .as_str()
        .unwrap()
        .contains("empty buffer"));
}

// ── TTS output path ────────────────────────────────────────

/// Reflects the input text back as bytes so tests can prove
/// the driver passed the collected response text through to
/// synthesize().
#[derive(Debug)]
struct SpyTts {
    last_voice: Arc<std::sync::Mutex<Option<String>>>,
    last_format: Arc<std::sync::Mutex<Option<String>>>,
}

impl SpeechSynthesizer for SpyTts {
    fn synthesize(&self, input: &str, opts: &SpeechOptions) -> Result<SynthesizedAudio, String> {
        *self.last_voice.lock().unwrap() = Some(opts.voice.clone());
        *self.last_format.lock().unwrap() = Some(opts.response_format.clone());
        let content_type = match opts.response_format.as_str() {
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            other => return Err(format!("unsupported format {other}")),
        };
        Ok(SynthesizedAudio {
            bytes: input.as_bytes().to_vec(),
            content_type: content_type.into(),
        })
    }
}

fn state_with_tts(model_name: &str) -> (
    Arc<ServerState>,
    Arc<std::sync::Mutex<Option<String>>>,
    Arc<std::sync::Mutex<Option<String>>>,
) {
    let last_voice = Arc::new(std::sync::Mutex::new(None));
    let last_format = Arc::new(std::sync::Mutex::new(None));
    let synth = Arc::new(SpyTts {
        last_voice: Arc::clone(&last_voice),
        last_format: Arc::clone(&last_format),
    });
    let mut state = ServerState::new().with_speech_synthesizer(synth);
    state.add_model(model_name, Box::new(EchoModel), Arc::new(PlainTemplate::default()));
    (Arc::new(state), last_voice, last_format)
}

#[tokio::test]
async fn tts_emits_audio_delta_when_synthesizer_registered() {
    let (state, last_voice, last_format) = state_with_tts("m");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m").await;
    let _created = recv_json(&mut s).await;

    // Set voice + format to non-defaults so we can prove they
    // reach synthesize().
    send_json(
        &mut s,
        serde_json::json!({
            "type": "session.update",
            "session": {"voice": "shimmer", "output_audio_format": "wav"},
        }),
    )
    .await;
    let _ = recv_json(&mut s).await;

    // Give the model a prompt so it emits SOME text.
    send_json(
        &mut s,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {"type": "message", "role": "user",
                     "content": [{"type": "input_text", "text": "hi"}]},
        }),
    )
    .await;
    let _ = recv_json(&mut s).await;
    send_json(&mut s, serde_json::json!({"type": "response.create"})).await;

    let mut saw_audio_delta = false;
    let mut saw_audio_done = false;
    let mut saw_transcript_done = false;
    let mut audio_delta_b64: Option<String> = None;
    let mut collected_text = String::new();
    let mut done_seen = false;
    for _ in 0..64 {
        let ev = recv_json(&mut s).await;
        match ev["type"].as_str().unwrap() {
            "response.created" => continue,
            "response.text.delta" => {
                collected_text.push_str(ev["delta"].as_str().unwrap());
            }
            "response.text.done" => {}
            "response.audio.delta" => {
                saw_audio_delta = true;
                audio_delta_b64 = Some(ev["delta"].as_str().unwrap().to_string());
            }
            "response.audio.done" => saw_audio_done = true,
            "response.audio_transcript.done" => {
                saw_transcript_done = true;
                assert_eq!(
                    ev["transcript"].as_str().unwrap(),
                    collected_text,
                    "audio_transcript.done text should match the text pass"
                );
            }
            "response.done" => {
                done_seen = true;
                break;
            }
            other => panic!("unexpected event: {other}"),
        }
    }
    assert!(done_seen);
    assert!(saw_audio_delta && saw_audio_done && saw_transcript_done);

    // Round-trip: base64 of `collected_text` must match the
    // delta payload — the SpyTts reflects input as bytes.
    let expected_b64 = base64::engine::general_purpose::STANDARD.encode(collected_text.as_bytes());
    assert_eq!(audio_delta_b64.unwrap(), expected_b64);
    assert_eq!(last_voice.lock().unwrap().as_deref(), Some("shimmer"));
    assert_eq!(last_format.lock().unwrap().as_deref(), Some("wav"));
}

#[tokio::test]
async fn tts_skipped_when_modalities_omit_audio() {
    let (state, last_voice, _) = state_with_tts("m");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m").await;
    let _created = recv_json(&mut s).await;

    // Explicitly opt out of audio.
    send_json(
        &mut s,
        serde_json::json!({
            "type": "session.update",
            "session": {"modalities": ["text"]},
        }),
    )
    .await;
    let _ = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {"type": "message", "role": "user",
                     "content": [{"type": "input_text", "text": "hi"}]},
        }),
    )
    .await;
    let _ = recv_json(&mut s).await;
    send_json(&mut s, serde_json::json!({"type": "response.create"})).await;

    let mut done = false;
    let mut any_audio = false;
    for _ in 0..16 {
        let ev = recv_json(&mut s).await;
        match ev["type"].as_str().unwrap() {
            "response.audio.delta"
            | "response.audio.done"
            | "response.audio_transcript.done" => any_audio = true,
            "response.done" => {
                done = true;
                break;
            }
            _ => {}
        }
    }
    assert!(done);
    assert!(!any_audio, "audio frames must NOT fire when modalities=[text]");
    assert!(last_voice.lock().unwrap().is_none(), "synthesize() should not have been called");
}

#[tokio::test]
async fn tts_backend_error_surfaces_as_error_frame_not_response_failure() {
    // Format the SpyTts rejects → error frame arrives; the
    // response.done still lands with status=completed since
    // the text pass succeeded.
    let (state, _, _) = state_with_tts("m");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m").await;
    let _created = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({
            "type": "session.update",
            "session": {"output_audio_format": "opus"},
        }),
    )
    .await;
    let _ = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({
            "type": "conversation.item.create",
            "item": {"type": "message", "role": "user",
                     "content": [{"type": "input_text", "text": "hi"}]},
        }),
    )
    .await;
    let _ = recv_json(&mut s).await;
    send_json(&mut s, serde_json::json!({"type": "response.create"})).await;

    let mut saw_error = false;
    let mut done_status: Option<String> = None;
    for _ in 0..32 {
        let ev = recv_json(&mut s).await;
        match ev["type"].as_str().unwrap() {
            "error" => {
                saw_error = true;
                assert_eq!(ev["error"]["code"], "synthesize_error");
            }
            "response.done" => {
                done_status = Some(ev["response"]["status"].as_str().unwrap().to_string());
                break;
            }
            _ => {}
        }
    }
    assert!(saw_error);
    assert_eq!(done_status.as_deref(), Some("completed"));
}

#[tokio::test]
async fn audio_append_with_invalid_base64_returns_error() {
    let (state, _, _) = state_with_stt_and_model("m1", "x");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m1").await;
    let _created = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": "!!!!!not-base64"}),
    )
    .await;
    let ev = recv_json(&mut s).await;
    assert_eq!(ev["type"], "error");
    assert!(ev["error"]["message"]
        .as_str()
        .unwrap()
        .contains("base64 decode failed"));
}
