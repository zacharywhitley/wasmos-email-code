//! Remote-OpenAI runtime satisfier for the LLM engine SPI.
//!
//! Exports `tegmentum:cognition-llm-engine/llm-engine@0.1.0`
//! and delegates every generate() call to a remote OpenAI-
//! compatible `POST /v1/chat/completions` endpoint via
//! `wasi:http/outgoing-handler`.
//!
//! Config (read via `wasi:cli/environment` at load() time):
//!
//! - `OPENAI_API_BASE` — default `https://api.openai.com`.
//! - `OPENAI_API_KEY`  — sent as `Authorization: Bearer` when
//!   set; omitted otherwise.
//! - `OPENAI_MODEL`    — default `gpt-3.5-turbo`; overrides
//!   whatever `ModelRef.tri` the caller passes.
//!
//! Sibling on the Rust side:
//! `cognition-remote-adapter::openai::OpenAiTransport`.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "openai-remote-llm-runtime-component",
            path: "wit",
            generate_all,
        });
    }

    use core::cell::RefCell;

    use serde::{Deserialize, Serialize};

    use bindings::wasi::cli::environment;
    use bindings::wasi::http::outgoing_handler;
    use bindings::wasi::http::types::{
        Fields, Method, OutgoingBody, OutgoingRequest, RequestOptions, Scheme,
    };
    use bindings::wasi::io::streams;

    use bindings::exports::tegmentum::cognition_llm_engine::llm_engine::Guest as LlmEngineGuest;
    use bindings::exports::tegmentum::cognition_llm_engine::types::{
        Content, DeviceKind, EngineError, EngineFeature, EngineInfo, EngineModel,
        ExecutionRequirements, FinishReason, Generation, GenerationError, GenerationEvent,
        GenerationOptions, Guest as TypesGuest, GuestEngineModel, GuestGeneration, GuestSession,
        LoadOptions, MemoryInfo, Message, ModelRef, Role, Session, SessionOptions,
        SessionStats, SupportDetail, SupportReason, SupportResult, Task, TextEvent,
        TokenizerRef, UsageEvent,
    };

    struct Component;

    const ENGINE_ID: &str = "cognition:openai-remote";
    const ENGINE_VERSION: &str = "0.1.0";
    const TOKENIZER_TRI: &str = "tg:tokenizer/cognition/openai-remote@0.1.0";

    const DEFAULT_API_BASE: &str = "https://api.openai.com";
    const DEFAULT_MODEL: &str = "gpt-3.5-turbo";

    fn env_get(key: &str) -> Option<String> {
        environment::get_environment()
            .into_iter()
            .find_map(|(k, v)| if k == key { Some(v) } else { None })
    }

    struct RemoteConfig {
        api_base: String,
        api_key: Option<String>,
        model: String,
    }

    impl RemoteConfig {
        fn from_env() -> Self {
            Self {
                api_base: env_get("OPENAI_API_BASE")
                    .unwrap_or_else(|| DEFAULT_API_BASE.into()),
                api_key: env_get("OPENAI_API_KEY").filter(|s| !s.is_empty()),
                model: env_get("OPENAI_MODEL").unwrap_or_else(|| DEFAULT_MODEL.into()),
            }
        }
    }

    // ── llm-engine interface impl ────────────────────────────

    impl LlmEngineGuest for Component {
        fn inspect() -> EngineInfo {
            EngineInfo {
                id: ENGINE_ID.into(),
                version: ENGINE_VERSION.into(),
                formats: vec!["application/vnd.openai.chat".into()],
                architectures: vec!["remote".into()],
                devices: vec![DeviceKind::Remote],
                features: vec![
                    EngineFeature::Streaming,
                    EngineFeature::Cancellation,
                    EngineFeature::ToolCalls,
                ],
            }
        }

        fn supports(
            _model: ModelRef,
            requirements: ExecutionRequirements,
        ) -> SupportResult {
            match requirements.task {
                Task::Chat | Task::TextGeneration => SupportResult::Supported(SupportDetail {
                    score: 60,
                    device: DeviceKind::Remote,
                    estimated_memory: Some(0),
                    features: vec![EngineFeature::Streaming, EngineFeature::Cancellation],
                }),
                _ => SupportResult::Unsupported(vec![SupportReason::UnsupportedTask]),
            }
        }

        fn load(
            _artifact: Vec<u8>,
            _options: LoadOptions,
        ) -> Result<EngineModel, EngineError> {
            // A remote engine has no weights to load.  We
            // freeze the config at load() so subsequent
            // generate() calls see a stable base URL / key /
            // model even if the process later mutates env
            // (which the WASI env surface doesn't allow
            // anyway, but stays explicit).
            let cfg = RemoteConfig::from_env();
            Ok(EngineModel::new(OpenAiEngineModel { config: cfg }))
        }
    }

    // ── types interface: resource impls ──────────────────────

    impl TypesGuest for Component {
        type EngineModel = OpenAiEngineModel;
        type Session = OpenAiSession;
        type Generation = OpenAiGeneration;
    }

    pub struct OpenAiEngineModel {
        config: RemoteConfig,
    }

    impl GuestEngineModel for OpenAiEngineModel {
        fn create_session(
            &self,
            _options: SessionOptions,
        ) -> Result<Session, EngineError> {
            Ok(Session::new(OpenAiSession {
                api_base: self.config.api_base.clone(),
                api_key: self.config.api_key.clone(),
                model: self.config.model.clone(),
                stats: RefCell::new(empty_stats()),
            }))
        }

        fn memory_usage(&self) -> MemoryInfo {
            MemoryInfo {
                weights: Some(0),
                kernels: None,
                kv_cache: None,
                temporary: None,
                gpu_buffers: None,
                tokenizer: Some(0),
            }
        }

        fn tokenizer(&self) -> TokenizerRef {
            TokenizerRef {
                tri: TOKENIZER_TRI.into(),
            }
        }
    }

    pub struct OpenAiSession {
        api_base: String,
        api_key: Option<String>,
        model: String,
        stats: RefCell<SessionStats>,
    }

    impl GuestSession for OpenAiSession {
        fn generate(
            &self,
            messages: Vec<Message>,
            options: GenerationOptions,
        ) -> Result<Generation, GenerationError> {
            let payload = build_request_payload(&self.model, &messages, &options)?;
            let payload_bytes =
                serde_json::to_vec(&payload).map_err(|e| {
                    GenerationError::InvalidInput(format!("serialize request: {e}"))
                })?;

            let response_bytes =
                http_post_json(&self.api_base, self.api_key.as_deref(), &payload_bytes)
                    .map_err(GenerationError::EngineFailure)?;

            let parsed: ChatCompletionResponse = serde_json::from_slice(&response_bytes)
                .map_err(|e| {
                    GenerationError::EngineFailure(format!("parse response: {e}"))
                })?;

            let (text, input_tokens, output_tokens, finish) = parsed.into_generation();

            {
                let mut s = self.stats.borrow_mut();
                s.input_tokens = s.input_tokens.saturating_add(input_tokens);
                s.output_tokens = s.output_tokens.saturating_add(output_tokens);
            }

            let mut queue: Vec<GenerationEvent> = Vec::with_capacity(3);
            if !text.is_empty() {
                queue.push(GenerationEvent::Text(TextEvent { text }));
            }
            queue.push(GenerationEvent::Usage(UsageEvent {
                input_tokens,
                output_tokens,
            }));
            queue.push(GenerationEvent::Finish(finish));

            Ok(Generation::new(OpenAiGeneration {
                queue: RefCell::new(queue.into_iter()),
            }))
        }

        fn reset(&self) {
            *self.stats.borrow_mut() = empty_stats();
        }

        fn stats(&self) -> SessionStats {
            self.stats.borrow().clone()
        }
    }

    pub struct OpenAiGeneration {
        queue: RefCell<std::vec::IntoIter<GenerationEvent>>,
    }

    impl GuestGeneration for OpenAiGeneration {
        fn next(&self) -> Result<Option<GenerationEvent>, GenerationError> {
            Ok(self.queue.borrow_mut().next())
        }

        fn cancel(&self) {
            self.queue.borrow_mut().by_ref().for_each(drop);
        }
    }

    fn empty_stats() -> SessionStats {
        SessionStats {
            input_tokens: 0,
            output_tokens: 0,
            load_duration_ns: None,
            prefill_duration_ns: 0,
            decode_duration_ns: 0,
            first_token_duration_ns: None,
            peak_memory: None,
        }
    }

    // ── Request / response types ────────────────────────────

    #[derive(Serialize)]
    struct ChatCompletionRequest<'a> {
        model: &'a str,
        messages: Vec<ChatMessage<'a>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        max_tokens: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        temperature: Option<f32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        top_p: Option<f32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        seed: Option<u64>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        stop: Vec<String>,
    }

    #[derive(Serialize)]
    struct ChatMessage<'a> {
        role: &'a str,
        content: String,
    }

    #[derive(Deserialize)]
    struct ChatCompletionResponse {
        #[serde(default)]
        choices: Vec<ChatChoice>,
        #[serde(default)]
        usage: Option<ChatUsage>,
    }

    #[derive(Deserialize)]
    struct ChatChoice {
        message: ChatChoiceMessage,
        #[serde(default)]
        finish_reason: Option<String>,
    }

    #[derive(Deserialize)]
    struct ChatChoiceMessage {
        #[serde(default)]
        content: Option<String>,
    }

    #[derive(Deserialize)]
    struct ChatUsage {
        #[serde(default)]
        prompt_tokens: u64,
        #[serde(default)]
        completion_tokens: u64,
    }

    impl ChatCompletionResponse {
        fn into_generation(self) -> (String, u64, u64, FinishReason) {
            let usage = self.usage.unwrap_or(ChatUsage {
                prompt_tokens: 0,
                completion_tokens: 0,
            });
            let (text, finish) = self
                .choices
                .into_iter()
                .next()
                .map(|c| {
                    let text = c.message.content.unwrap_or_default();
                    let finish = match c.finish_reason.as_deref() {
                        Some("length") => FinishReason::Length,
                        Some("tool_calls") => FinishReason::ToolCall,
                        Some("content_filter") => FinishReason::ContentFilter,
                        _ => FinishReason::Stop,
                    };
                    (text, finish)
                })
                .unwrap_or_else(|| (String::new(), FinishReason::Stop));
            (text, usage.prompt_tokens, usage.completion_tokens, finish)
        }
    }

    fn build_request_payload<'a>(
        model: &'a str,
        messages: &'a [Message],
        options: &GenerationOptions,
    ) -> Result<ChatCompletionRequest<'a>, GenerationError> {
        let mut wire_messages = Vec::with_capacity(messages.len());
        for msg in messages {
            let role = match msg.role {
                Role::System => "system",
                Role::Developer => "developer",
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
            };
            let text = msg
                .content
                .iter()
                .filter_map(|c| match c {
                    Content::Text(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("");
            wire_messages.push(ChatMessage {
                role,
                content: text,
            });
        }

        Ok(ChatCompletionRequest {
            model,
            messages: wire_messages,
            max_tokens: options.max_output_tokens,
            temperature: options.temperature,
            top_p: options.top_p,
            seed: options.seed,
            stop: options.stop.clone(),
        })
    }

    // ── wasi:http client dance ──────────────────────────────

    fn http_post_json(
        api_base: &str,
        api_key: Option<&str>,
        payload: &[u8],
    ) -> Result<Vec<u8>, String> {
        let (scheme, authority, base_path) = parse_base_url(api_base)?;
        let path_with_query = if base_path.is_empty() || base_path == "/" {
            "/v1/chat/completions".to_string()
        } else {
            format!("{}/v1/chat/completions", base_path.trim_end_matches('/'))
        };

        let mut header_pairs: Vec<(String, Vec<u8>)> = vec![
            (
                "content-type".to_string(),
                b"application/json".to_vec(),
            ),
            ("user-agent".to_string(), b"cognition-openai-remote/0.1.0".to_vec()),
            (
                "content-length".to_string(),
                payload.len().to_string().into_bytes(),
            ),
        ];
        if let Some(key) = api_key {
            header_pairs.push((
                "authorization".to_string(),
                format!("Bearer {key}").into_bytes(),
            ));
        }
        let headers = Fields::from_list(&header_pairs)
            .map_err(|e| format!("Fields::from_list: {e:?}"))?;

        let request = OutgoingRequest::new(headers);
        request
            .set_method(&Method::Post)
            .map_err(|()| "set_method failed".to_string())?;
        request
            .set_scheme(Some(&scheme))
            .map_err(|()| "set_scheme failed".to_string())?;
        request
            .set_authority(Some(&authority))
            .map_err(|()| "set_authority failed".to_string())?;
        request
            .set_path_with_query(Some(&path_with_query))
            .map_err(|()| "set_path_with_query failed".to_string())?;

        let outgoing_body = request
            .body()
            .map_err(|_| "outgoing_body claim failed".to_string())?;

        let opts = RequestOptions::new();
        let _ = opts.set_connect_timeout(Some(30_000_000_000));
        let _ = opts.set_first_byte_timeout(Some(60_000_000_000));
        let _ = opts.set_between_bytes_timeout(Some(30_000_000_000));

        let future_response = outgoing_handler::handle(request, Some(opts))
            .map_err(|e| format!("outgoing_handler::handle: {e:?}"))?;

        // Write the body.
        {
            let body_stream = outgoing_body
                .write()
                .map_err(|_| "outgoing_body::write failed".to_string())?;
            let pollable = body_stream.subscribe();
            let mut remaining: &[u8] = payload;
            while !remaining.is_empty() {
                pollable.block();
                let permit = body_stream
                    .check_write()
                    .map_err(|e| format!("body stream check_write: {e:?}"))?;
                let take = remaining.len().min(permit as usize);
                let (chunk, rest) = remaining.split_at(take);
                remaining = rest;
                body_stream
                    .write(chunk)
                    .map_err(|e| format!("body stream write: {e:?}"))?;
            }
            body_stream
                .flush()
                .map_err(|e| format!("body stream flush: {e:?}"))?;
            pollable.block();
            body_stream
                .check_write()
                .map_err(|e| format!("body stream check_write after flush: {e:?}"))?;
        }
        OutgoingBody::finish(outgoing_body, None)
            .map_err(|e| format!("OutgoingBody::finish: {e:?}"))?;

        // Drain the response.
        let incoming = match future_response.get() {
            Some(inner) => inner
                .map_err(|()| "future_response.get() reported already-taken".to_string())?
                .map_err(|e| format!("outgoing_handler error: {e:?}"))?,
            None => {
                let pollable = future_response.subscribe();
                pollable.block();
                future_response
                    .get()
                    .ok_or_else(|| "future_response ready but no value".to_string())?
                    .map_err(|()| "future_response already taken".to_string())?
                    .map_err(|e| format!("outgoing_handler error: {e:?}"))?
            }
        };

        let status = incoming.status();
        let body_handle = incoming
            .consume()
            .map_err(|()| "incoming::consume() failed".to_string())?;
        let stream = body_handle
            .stream()
            .map_err(|_| "incoming body has no stream".to_string())?;
        let pollable = stream.subscribe();

        let mut body_bytes = Vec::new();
        loop {
            pollable.block();
            match stream.read(1024 * 64) {
                Ok(chunk) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    body_bytes.extend_from_slice(&chunk);
                }
                Err(streams::StreamError::Closed) => break,
                Err(e) => return Err(format!("body stream read: {e:?}")),
            }
        }

        if !(200..300).contains(&status) {
            let preview = String::from_utf8_lossy(&body_bytes);
            let head: String = preview.chars().take(512).collect();
            return Err(format!("HTTP {status}: {head}"));
        }
        Ok(body_bytes)
    }

    /// Parse `https://api.openai.com` /
    /// `http://localhost:8080/prefix` into
    /// (scheme, authority, base_path).
    fn parse_base_url(url: &str) -> Result<(Scheme, String, String), String> {
        let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
            (Scheme::Https, rest)
        } else if let Some(rest) = url.strip_prefix("http://") {
            (Scheme::Http, rest)
        } else {
            return Err(format!("OPENAI_API_BASE must start with http:// or https://: {url}"));
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (rest[..i].to_string(), rest[i..].to_string()),
            None => (rest.to_string(), String::new()),
        };
        if authority.is_empty() {
            return Err(format!("OPENAI_API_BASE has empty authority: {url}"));
        }
        Ok((scheme, authority, path))
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
