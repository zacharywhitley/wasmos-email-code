// Needle tool-call semantic guest — text / audio input → structured
// function_calls JSON via Cactus's needle3 model.
//
// Native-host builds (cargo test) can't link the wit-bindgen output
// (wasm-only extern symbols); gate the whole component on wasm family.

#[cfg(target_family = "wasm")]
mod component {
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "cactus-tool-call",
        path: "../../wit",
        generate_all,
    });
}

#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::tool_call::{
    Guest, Response, ResponseKind, ScoredCall, ToolCallError, ToolCallOptions, ToolSchema,
};
use bindings::host::cactus_engine::runtime::{self as cactus, CompleteOptions, Model};

struct Component;

const BUNDLE_PATH: &str = "/models/needle3/needle3.cact";

impl Guest for Component {
    fn call(
        input: String,
        schema: ToolSchema,
        options: Option<ToolCallOptions>,
    ) -> Result<Response, ToolCallError> {
        let model = Model::load_from_path(BUNDLE_PATH)
            .map_err(|f| ToolCallError::InferenceFailed(cactus_err(f)))?;
        let opts = build_opts(&schema, options.as_ref());
        let r = model
            .complete_text(&input, &opts)
            .map_err(|f| ToolCallError::InferenceFailed(cactus_err(f)))?;
        parse_cactus_response(&r.json, options.as_ref())
    }

    fn call_from_audio(
        pcm: Vec<f32>,
        schema: ToolSchema,
        options: Option<ToolCallOptions>,
    ) -> Result<Response, ToolCallError> {
        if pcm.is_empty() {
            return Err(ToolCallError::InvalidInput("pcm empty".into()));
        }
        let model = Model::load_from_path(BUNDLE_PATH)
            .map_err(|f| ToolCallError::InferenceFailed(cactus_err(f)))?;
        // Caller must also have loaded whistle.cact on the SAME engine
        // beforehand (Cactus's engine holds one text + one speech
        // model at a time).
        let opts = build_opts(&schema, options.as_ref());
        let r = model
            .complete_audio(&pcm, &opts)
            .map_err(|f| ToolCallError::InferenceFailed(cactus_err(f)))?;
        parse_cactus_response(&r.json, options.as_ref())
    }
}

fn build_opts(schema: &ToolSchema, options: Option<&ToolCallOptions>) -> CompleteOptions {
    CompleteOptions {
        max_new_tokens: options.map(|o| o.max_new_tokens).unwrap_or(256),
        system_prompt: options
            .and_then(|o| o.system_prompt.clone())
            .unwrap_or_default(),
        tools_json: schema.tools_json.clone(),
        tool_index_path: String::new(),
        temperature: options.and_then(|o| o.temperature),
        top_p: None,
        top_k: None,
    }
}

fn parse_cactus_response(
    json: &str,
    options: Option<&ToolCallOptions>,
) -> Result<Response, ToolCallError> {
    // Cactus returns a JSON object like:
    //   {"type":"function_calls","function_calls":[{"name":"…","arguments":{…}}],
    //    "reasoning":"…","confidence":0.87,"suppressed_calls":[]}
    //   or
    //   {"type":"message","content":"…"}
    //
    // We don't link a JSON library in the component — the engine does
    // the parsing on its side anyway.  Here we do minimal string
    // probing: look for the top-level `"type"` and `"confidence"`
    // fields.  Downstream consumers get the raw JSON for full parsing.
    let kind = if json.contains("\"type\":\"function_calls\"") || json.contains("\"type\": \"function_calls\"") {
        ResponseKind::FunctionCalls
    } else if json.contains("\"type\":\"message\"") || json.contains("\"type\": \"message\"") {
        ResponseKind::Message
    } else {
        ResponseKind::Refused
    };
    let confidence = probe_confidence(json);
    let threshold = options.and_then(|o| o.confidence_threshold).unwrap_or(0.0);
    let effective_kind = if confidence < threshold {
        ResponseKind::Refused
    } else {
        kind
    };
    Ok(Response {
        kind: effective_kind,
        text: json.to_string(),
        // Caller parses the structured call list from `text` (JSON).
        // A richer component revision could unmarshal into
        // `ScoredCall` records; left as pass-through until the live
        // engine path is validated.
        calls: Vec::<ScoredCall>::new(),
        confidence,
    })
}

fn probe_confidence(json: &str) -> f32 {
    // Find `"confidence": <number>` or `"confidence":<number>`.
    let needle = "\"confidence\"";
    if let Some(idx) = json.find(needle) {
        let after = &json[idx + needle.len()..];
        let after = after.trim_start().trim_start_matches(':').trim_start();
        let num_end = after.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
            .unwrap_or(after.len());
        after[..num_end].parse::<f32>().unwrap_or(0.0)
    } else {
        0.0
    }
}

fn cactus_err(f: cactus::Failure) -> String {
    match f {
        cactus::Failure::UnknownFormat(s) => format!("unknown-format: {s}"),
        cactus::Failure::TypeMismatch(s) => format!("type-mismatch: {s}"),
        cactus::Failure::ExecutionFailed(s) => format!("execution-failed: {s}"),
        cactus::Failure::InvalidInput(s) => format!("invalid-input: {s}"),
    }
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
} // mod component
