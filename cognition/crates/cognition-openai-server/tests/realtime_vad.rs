//! Server-side VAD wiring — turn_detection.type=="server_vad"
//! + input_audio_buffer.speech_started/stopped/committed events
//! + auto-commit + auto-response.create.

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
    router, ServerState, SpeechRecognizer, TranscriptionOptions, TranscriptionResponse,
    VadConfig, VadDecision, VadDetector, VadFactoryFn,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMsg;

/// Scripted VAD: emits SpeechStarted on the Nth analyze call
/// (from 0 the first call), Continue between, and SpeechEnded
/// on the Mth call. Everything after is Continue. Records the
/// sample rate from its VadConfig.
#[derive(Debug)]
struct ScriptedVad {
    calls: usize,
    start_at: usize,
    end_at: usize,
    saw_rate: Arc<std::sync::Mutex<Option<u32>>>,
    sample_rate_hz: u32,
    saw_threshold: Arc<std::sync::Mutex<Option<f32>>>,
    saw_silence_ms: Arc<std::sync::Mutex<Option<u32>>>,
}

impl VadDetector for ScriptedVad {
    fn analyze(&mut self, _frame: &[u8]) -> VadDecision {
        // sample_rate is captured on the detector via its
        // VadConfig at construction time; expose it here for
        // the test to verify the factory got it.
        *self.saw_rate.lock().unwrap() = Some(self.sample_rate_hz);
        let n = self.calls;
        self.calls += 1;
        if n == self.start_at {
            VadDecision::SpeechStarted
        } else if n == self.end_at {
            VadDecision::SpeechEnded
        } else {
            VadDecision::Continue
        }
    }
}

#[derive(Debug)]
struct FakeStt {
    text: String,
}
impl SpeechRecognizer for FakeStt {
    fn transcribe(
        &self,
        _audio: &[u8],
        _o: &TranscriptionOptions,
    ) -> Result<TranscriptionResponse, String> {
        Ok(TranscriptionResponse {
            text: self.text.clone(),
        })
    }
}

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
        _o: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        use cognition_llm::types::Content;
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

fn state_with_vad(
    model_name: &str,
    start_at: usize,
    end_at: usize,
    transcript: &str,
) -> (
    Arc<ServerState>,
    Arc<std::sync::Mutex<Option<u32>>>,
    Arc<std::sync::Mutex<Option<f32>>>,
    Arc<std::sync::Mutex<Option<u32>>>,
) {
    let saw_rate = Arc::new(std::sync::Mutex::new(None));
    let saw_threshold = Arc::new(std::sync::Mutex::new(None));
    let saw_silence = Arc::new(std::sync::Mutex::new(None));
    let sr_clone = Arc::clone(&saw_rate);
    let th_clone = Arc::clone(&saw_threshold);
    let sil_clone = Arc::clone(&saw_silence);
    let factory = Arc::new(VadFactoryFn::new(move |cfg: &VadConfig| {
        // Record threshold + silence_duration_ms at
        // construction so tests can verify the knobs reached
        // the factory verbatim.
        *th_clone.lock().unwrap() = cfg.threshold;
        *sil_clone.lock().unwrap() = cfg.silence_duration_ms;
        Box::new(ScriptedVad {
            calls: 0,
            start_at,
            end_at,
            saw_rate: Arc::clone(&sr_clone),
            sample_rate_hz: cfg.sample_rate_hz,
            saw_threshold: Arc::clone(&th_clone),
            saw_silence_ms: Arc::clone(&sil_clone),
        }) as Box<dyn VadDetector>
    }));
    let mut state = ServerState::new()
        .with_vad_factory(factory)
        .with_speech_recognizer(Arc::new(FakeStt {
            text: transcript.into(),
        }));
    state.add_model(model_name, Box::new(EchoModel), Arc::new(PlainTemplate::default()));
    (Arc::new(state), saw_rate, saw_threshold, saw_silence)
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
async fn server_vad_speech_ended_triggers_auto_commit_and_auto_response() {
    // ScriptedVad: start on frame 0, end on frame 2. So append
    // three frames total; on the third the driver sees
    // SpeechEnded → speech_stopped + committed events → STT
    // transcribe → auto-response.create → EchoModel echoes
    // "ack:<transcript>".
    let (state, saw_rate, _, _) = state_with_vad("m", 0, 2, "hello vad");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m").await;
    let _created = recv_json(&mut s).await;

    // Opt into server VAD.
    send_json(
        &mut s,
        serde_json::json!({
            "type": "session.update",
            "session": {
                "input_audio_format": "pcm16",
                "turn_detection": {"type": "server_vad"},
            },
        }),
    )
    .await;
    let _ = recv_json(&mut s).await; // session.updated

    // Three append frames.
    for _ in 0..3 {
        send_json(
            &mut s,
            serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"AAAA")}),
        )
        .await;
    }

    // Drain until response.done — collect the events we care about.
    let mut saw_started = false;
    let mut saw_stopped = false;
    let mut saw_committed = false;
    let mut saw_transcription = false;
    let mut saw_response_done = false;
    let mut ack_text = String::new();
    for _ in 0..64 {
        let ev = recv_json(&mut s).await;
        match ev["type"].as_str().unwrap() {
            "input_audio_buffer.speech_started" => saw_started = true,
            "input_audio_buffer.speech_stopped" => saw_stopped = true,
            "input_audio_buffer.committed" => saw_committed = true,
            "conversation.item.created" => {
                // Not asserting shape — could be the user item
                // from STT or the assistant placeholder.
            }
            "conversation.item.input_audio_transcription.completed" => {
                saw_transcription = true;
                assert_eq!(ev["transcript"], "hello vad");
            }
            "response.created" => {}
            "response.text.delta" => {
                ack_text.push_str(ev["delta"].as_str().unwrap());
            }
            "response.text.done" => {}
            "response.done" => {
                saw_response_done = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_started, "must emit speech_started");
    assert!(saw_stopped, "must emit speech_stopped");
    assert!(saw_committed, "must emit input_audio_buffer.committed");
    assert!(saw_transcription, "must emit transcription.completed");
    assert!(saw_response_done, "auto-response.create must complete");
    // EchoModel's ack must reflect the transcript.
    assert!(
        ack_text.contains("hello vad"),
        "model didn't see auto-transcribed text: {ack_text:?}"
    );
    // VAD saw the session's declared sample rate (pcm16 → 24000).
    assert_eq!(*saw_rate.lock().unwrap(), Some(24_000));
}

#[tokio::test]
async fn server_vad_create_response_false_skips_auto_response() {
    // Same script but turn_detection.create_response = false —
    // auto-commit fires, but no response.create afterwards.
    let (state, _, _, _) = state_with_vad("m", 0, 1, "quiet");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m").await;
    let _created = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({
            "type": "session.update",
            "session": {
                "turn_detection": {"type": "server_vad", "create_response": false},
            },
        }),
    )
    .await;
    let _ = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"AA")}),
    )
    .await;
    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"BB")}),
    )
    .await;

    let mut saw_committed = false;
    let mut saw_response_created = false;
    // Bounded drain — if we see response.created that's a bug;
    // otherwise expect committed + transcription only, then
    // fall through when no more events arrive within the loop.
    for _ in 0..12 {
        // Race-tolerant: use tokio::time::timeout so we don't
        // block forever waiting for a response that won't come.
        let ev = match tokio::time::timeout(
            std::time::Duration::from_millis(200),
            recv_json(&mut s),
        )
        .await
        {
            Ok(v) => v,
            Err(_) => break, // no more events for now
        };
        match ev["type"].as_str().unwrap() {
            "input_audio_buffer.committed" => saw_committed = true,
            "response.created" => saw_response_created = true,
            _ => {}
        }
    }
    assert!(saw_committed, "committed frame must fire");
    assert!(
        !saw_response_created,
        "create_response=false must skip auto response.create"
    );
}

/// A generation whose events pause on a channel so the test
/// can hold a response open long enough to fire a barge-in
/// mid-stream. `hold` is dropped by the test → the generator
/// resumes and finishes.
#[derive(Debug)]
struct HoldableModel {
    hold: Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>>,
}
impl EngineModel for HoldableModel {
    fn create_session(&self, _o: &SessionOptions) -> Result<Box<dyn Session>, EngineError> {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        *self.hold.lock().unwrap() = Some(tx);
        Ok(Box::new(HoldableSession {
            gate: Arc::new(std::sync::Mutex::new(Some(rx))),
        }))
    }
    fn memory_usage(&self) -> MemoryInfo {
        MemoryInfo::default()
    }
    fn tokenizer_ref(&self) -> TokenizerRef {
        TokenizerRef {
            tri: "tg:tokenizer/hold@0".into(),
        }
    }
}
#[derive(Debug)]
struct HoldableSession {
    gate: Arc<std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
}
impl Session for HoldableSession {
    fn generate(
        &mut self,
        _msgs: &[Message],
        _o: &GenerationOptions,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        // Non-cancellable path: hand out a fresh CancelSignal
        // nobody flips. The realtime driver always calls
        // generate_cancellable, so this branch is only here
        // to satisfy the trait's non-default requirement.
        self.generate_cancellable(
            _msgs,
            _o,
            &cognition_llm::CancelSignal::new(),
        )
    }
    fn generate_cancellable(
        &mut self,
        _msgs: &[Message],
        _o: &GenerationOptions,
        cancel: &cognition_llm::CancelSignal,
    ) -> Result<Box<dyn Generation>, GenerationError> {
        // Store the SPI CancelSignal on the generation so its
        // in-generation blocking loop can poll it directly.
        // Without this, run_generation_streaming's cancel
        // check between gen.next() calls never fires — the
        // blocking gen.next() itself is what's stuck.
        let rx = self.gate.lock().unwrap().take();
        Ok(Box::new(HoldableGeneration {
            gate: rx,
            emitted: false,
            cancel_signal: cancel.clone(),
        }))
    }
    fn reset(&mut self) {}
    fn stats(&self) -> SessionStats {
        SessionStats::default()
    }
}
#[derive(Debug)]
struct HoldableGeneration {
    gate: Option<std::sync::mpsc::Receiver<()>>,
    emitted: bool,
    cancel_signal: cognition_llm::CancelSignal,
}
impl Generation for HoldableGeneration {
    fn next(&mut self) -> Result<Option<GenerationEvent>, GenerationError> {
        // First .next() blocks on the gate. Test drops the
        // sender to release, OR the shared CancelSignal
        // flips (barge-in path) and we short-circuit.
        if !self.emitted {
            if let Some(rx) = self.gate.take() {
                loop {
                    if self.cancel_signal.is_cancelled() {
                        return Ok(Some(GenerationEvent::Finish(FinishReason::Cancelled)));
                    }
                    match rx.recv_timeout(std::time::Duration::from_millis(25)) {
                        Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    }
                }
            }
            self.emitted = true;
            return Ok(Some(GenerationEvent::Text(TextEvent {
                text: "long-response".into(),
            })));
        }
        Ok(Some(GenerationEvent::Finish(FinishReason::Stop)))
    }
    fn cancel(&mut self) {
        // Both signals do the same thing — cancel_signal is
        // what the blocking loop polls, so make gen.cancel()
        // fire it too so callers that only see Generation see
        // consistent behavior.
        self.cancel_signal.cancel();
    }
}

fn state_with_holdable_vad(
    model_name: &str,
    hold: Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>>,
) -> Arc<ServerState> {
    // VAD script: SpeechStarted on frame 0, SpeechEnded never
    // (test drives barge-in via that first frame, not commit).
    let factory = Arc::new(VadFactoryFn::new(|cfg: &VadConfig| {
        Box::new(ScriptedVad {
            calls: 0,
            start_at: 0,
            end_at: usize::MAX,
            saw_rate: Arc::new(std::sync::Mutex::new(None)),
            sample_rate_hz: cfg.sample_rate_hz,
            saw_threshold: Arc::new(std::sync::Mutex::new(None)),
            saw_silence_ms: Arc::new(std::sync::Mutex::new(None)),
        }) as Box<dyn VadDetector>
    }));
    let mut state = ServerState::new()
        .with_vad_factory(factory)
        .with_speech_recognizer(Arc::new(FakeStt { text: "irrelevant".into() }));
    state.add_model(
        model_name,
        Box::new(HoldableModel { hold }),
        Arc::new(PlainTemplate::default()),
    );
    Arc::new(state)
}

/// TTS that blocks on a gate before returning bytes. The
/// test flips a barge-in cancel while synthesize() is
/// still running; the driver's cancel check between synth
/// return and audio.delta emission must skip the frames.
#[derive(Debug)]
struct SlowTts {
    gate: Arc<std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
}
impl cognition_openai_server::SpeechSynthesizer for SlowTts {
    fn synthesize(
        &self,
        input: &str,
        _o: &cognition_openai_server::SpeechOptions,
    ) -> Result<cognition_openai_server::SynthesizedAudio, String> {
        if let Some(rx) = self.gate.lock().unwrap().take() {
            let _ = rx.recv();
        }
        Ok(cognition_openai_server::SynthesizedAudio {
            bytes: input.as_bytes().to_vec(),
            content_type: "audio/mpeg".into(),
        })
    }
}

#[tokio::test]
async fn vad_barge_in_during_tts_synth_skips_audio_frames() {
    // Session opts into audio modality (VAD's create_response
    // will use default; SlowTts pauses synth). VAD script
    // fires SpeechStarted on the FIRST append frame — but the
    // test appends AFTER response.text.done has already
    // fired, so the driver is inside its TTS spawn_blocking
    // when the barge-in cancel arrives.
    let (tx_gate, rx_gate) = std::sync::mpsc::channel::<()>();
    let gate_state = Arc::new(std::sync::Mutex::new(Some(rx_gate)));
    let slow_tts = Arc::new(SlowTts {
        gate: Arc::clone(&gate_state),
    });

    let factory = Arc::new(VadFactoryFn::new(|cfg: &VadConfig| {
        Box::new(ScriptedVad {
            calls: 0,
            start_at: 0,
            end_at: usize::MAX,
            saw_rate: Arc::new(std::sync::Mutex::new(None)),
            sample_rate_hz: cfg.sample_rate_hz,
            saw_threshold: Arc::new(std::sync::Mutex::new(None)),
            saw_silence_ms: Arc::new(std::sync::Mutex::new(None)),
        }) as Box<dyn VadDetector>
    }));
    let mut state = ServerState::new()
        .with_vad_factory(factory)
        .with_speech_recognizer(Arc::new(FakeStt {
            text: "unused".into(),
        }))
        .with_speech_synthesizer(slow_tts);
    state.add_model("m", Box::new(EchoModel), Arc::new(PlainTemplate::default()));
    let addr = spawn(Arc::new(state)).await;
    let mut s = ws_connect(addr, "m").await;
    let _created = recv_json(&mut s).await;

    // Opt into server VAD + audio modality (default).
    send_json(
        &mut s,
        serde_json::json!({
            "type": "session.update",
            "session": {
                "turn_detection": {"type": "server_vad", "create_response": false},
            },
        }),
    )
    .await;
    let _ = recv_json(&mut s).await;

    // Fire response.create — EchoModel emits its text
    // events fast, then the driver enters TTS synth which
    // blocks on the gate.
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

    // Wait for text.done — that means the driver is either
    // in TTS synth or about to enter it.
    loop {
        let ev = recv_json(&mut s).await;
        if ev["type"] == "response.text.done" {
            break;
        }
    }

    // Now fire the barge-in append; ScriptedVad emits
    // SpeechStarted → speech_started + response.cancelled →
    // driver's TTS branch observes cancel after synth returns
    // and skips the audio frames.
    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"AA")}),
    )
    .await;

    // Wait for BOTH speech_started AND response.cancelled to
    // arrive before releasing the synth gate. Without this
    // synchronization the test is racy: releasing the gate
    // first lets the drain loop see the chunk before the
    // reader has processed the append and set the cancel
    // flag, so the delta escapes.
    let mut saw_cancelled = false;
    let mut saw_started = false;
    while !(saw_started && saw_cancelled) {
        let ev = recv_json(&mut s).await;
        match ev["type"].as_str().unwrap() {
            "input_audio_buffer.speech_started" => saw_started = true,
            "response.cancelled" => saw_cancelled = true,
            _ => {}
        }
    }

    // Release the synth. The driver's drain loop must observe
    // cancel between the chunk arrival and the audio.delta
    // emission and skip the frames.
    let _ = tx_gate.send(());

    // Drain until response.done. audio.* frames must NOT
    // appear — that's the point of the barge-in.
    let mut done_status: Option<String> = None;
    let mut saw_any_audio = false;
    for _ in 0..32 {
        let ev = recv_json(&mut s).await;
        match ev["type"].as_str().unwrap() {
            "response.audio.delta"
            | "response.audio.done"
            | "response.audio_transcript.done" => saw_any_audio = true,
            "response.done" => {
                done_status = Some(ev["response"]["status"].as_str().unwrap().to_string());
                break;
            }
            _ => {}
        }
    }
    assert!(saw_cancelled, "must emit response.cancelled");
    assert!(
        !saw_any_audio,
        "audio frames must be skipped when barge-in fires during TTS"
    );
    assert_eq!(done_status.as_deref(), Some("cancelled"));
}

#[tokio::test]
async fn vad_speech_started_cancels_pending_response() {
    let hold: Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let state = state_with_holdable_vad("m", Arc::clone(&hold));
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m").await;
    let _created = recv_json(&mut s).await;

    // Opt into server VAD.
    send_json(
        &mut s,
        serde_json::json!({
            "type": "session.update",
            "session": {
                "turn_detection": {"type": "server_vad", "create_response": false},
            },
        }),
    )
    .await;
    let _ = recv_json(&mut s).await;

    // Push a user turn + fire response.create. HoldableModel's
    // generator blocks on `gate` — the response hangs until we
    // either drop the gate or cancel via barge-in.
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
    // Wait until response.created lands (proves the driver
    // task actually started).
    loop {
        let ev = recv_json(&mut s).await;
        if ev["type"] == "response.created" {
            break;
        }
    }

    // Now fire the barge-in frame. VAD script emits
    // SpeechStarted on the first append.
    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"AA")}),
    )
    .await;

    // Expect input_audio_buffer.speech_started AND
    // response.cancelled to arrive; then the driver observes
    // the cancel between events and closes with response.done
    // status=cancelled.
    let mut saw_speech_started = false;
    let mut saw_cancelled_ack = false;
    let mut done_status: Option<String> = None;
    for _ in 0..32 {
        let ev = recv_json(&mut s).await;
        match ev["type"].as_str().unwrap() {
            "input_audio_buffer.speech_started" => saw_speech_started = true,
            "response.cancelled" => saw_cancelled_ack = true,
            "response.done" => {
                done_status = Some(ev["response"]["status"].as_str().unwrap().to_string());
                break;
            }
            _ => {}
        }
    }
    // Release the holdable generator so the process exits
    // cleanly if the test somehow hung waiting on the socket.
    if let Some(tx) = hold.lock().unwrap().take() {
        let _ = tx.send(());
    }
    assert!(saw_speech_started, "must emit speech_started on barge-in");
    assert!(saw_cancelled_ack, "must emit response.cancelled");
    assert_eq!(done_status.as_deref(), Some("cancelled"));
}

#[tokio::test]
async fn server_vad_off_by_default_no_speech_events() {
    // No turn_detection block on session.update — VAD stays
    // off; append frames only feed the STT buffer, no wire
    // events fire from analyze.
    let (state, _, _, _) = state_with_vad("m", 0, 1, "unused");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m").await;
    let _created = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"AA")}),
    )
    .await;
    // Give the server a chance to emit anything spurious.
    let maybe = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        recv_json(&mut s),
    )
    .await;
    assert!(maybe.is_err(), "no wire events expected without turn_detection");
}

#[tokio::test]
async fn server_vad_threshold_and_silence_ms_reach_factory() {
    // Client-supplied turn_detection knobs must reach the
    // VadDetectorFactory verbatim via VadConfig so a real
    // detector (webrtc-vad, silero) can honor them.
    let (state, _, saw_threshold, saw_silence) =
        state_with_vad("m", 0, 1, "x");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m").await;
    let _created = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({
            "type": "session.update",
            "session": {
                "turn_detection": {
                    "type": "server_vad",
                    "threshold": 0.42,
                    "silence_duration_ms": 750,
                    "create_response": false,
                },
            },
        }),
    )
    .await;
    let _ = recv_json(&mut s).await; // session.updated

    // Send one append so the factory has definitely been
    // called (factory runs at session.update; append triggers
    // analyze which uses the config's sample rate).
    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"AA")}),
    )
    .await;
    // Bounded drain so we don't stall.
    let _ = tokio::time::timeout(std::time::Duration::from_millis(200), recv_json(&mut s)).await;

    let th = saw_threshold.lock().unwrap();
    assert!(th.is_some(), "threshold should have reached factory");
    let th_val = th.unwrap();
    assert!((th_val - 0.42).abs() < 1e-4, "threshold mismatch: {th_val}");
    assert_eq!(*saw_silence.lock().unwrap(), Some(750));
}

#[tokio::test]
async fn server_vad_g711_uses_8khz_sample_rate() {
    // pcm16 → 24000; g711 codecs → 8000. The VAD sees the
    // session's declared format.
    let (state, saw_rate, _, _) = state_with_vad("m", 0, 1, "x");
    let addr = spawn(state).await;
    let mut s = ws_connect(addr, "m").await;
    let _created = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({
            "type": "session.update",
            "session": {
                "input_audio_format": "g711_ulaw",
                "turn_detection": {"type": "server_vad", "create_response": false},
            },
        }),
    )
    .await;
    let _ = recv_json(&mut s).await;

    send_json(
        &mut s,
        serde_json::json!({"type": "input_audio_buffer.append", "audio": b64(b"AA")}),
    )
    .await;
    // Drain briefly so analyze() gets called.
    let _ = tokio::time::timeout(std::time::Duration::from_millis(200), recv_json(&mut s)).await;
    assert_eq!(*saw_rate.lock().unwrap(), Some(8_000));
}
