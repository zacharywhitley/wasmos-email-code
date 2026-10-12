// Needle VLM semantic guest (image → caption via Needle's VLM path).
// Imports host:cactus-engine (ADR-0004 Layer-1 primitive) and
// exports tegmentum:ai/caption.
//
// Native-host builds (cargo test) can't link the wit-bindgen output
// (wasm-only extern symbols); gate the whole component on wasm family.

#[cfg(target_family = "wasm")]
mod component {
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "cactus-vlm",
        path: "../../wit",
        generate_all,
    });
}

#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::caption::{
    CaptionError, CaptionOptions, Guest, Image,
};
use bindings::host::cactus_engine::runtime::{
    self as cactus, CompleteOptions, Model,
};

struct Component;

const BUNDLE_PATH: &str = "/models/needle3/needle3.cact";

impl Guest for Component {
    fn describe(image: Image, options: Option<CaptionOptions>) -> Result<String, CaptionError> {
        describe_impl(&image, options.as_ref())
    }
}

fn describe_impl(input: &Image, options: Option<&CaptionOptions>) -> Result<String, CaptionError> {
    if input.data.is_empty() {
        return Err(CaptionError::InvalidInput("image bytes empty".into()));
    }
    // Decode the image to a form Needle's VLM path accepts.  Cactus
    // ships `cactus_image_load` / `cactus_image_release` C verbs that
    // take raw file bytes; the WIT shape of host:cactus-engine today
    // doesn't expose those verbs — a future revision adds them.
    // Until then this component falls through to a text-prompt-only
    // complete() with a stock "describe the image" prompt as a
    // placeholder.  The real VLM path lands when host:cactus-engine
    // gains an `attach-image` verb.
    let model = Model::load_from_path(BUNDLE_PATH)
        .map_err(|f| CaptionError::InferenceFailed(cactus_err(f)))?;
    let max_length = options.and_then(|o| o.max_length).unwrap_or(80);
    let opts = CompleteOptions {
        max_new_tokens: max_length,
        system_prompt: String::new(),
        tools_json: String::new(),
        tool_index_path: String::new(),
        temperature: options.and_then(|o| o.temperature),
        top_p: None,
        top_k: options.and_then(|o| o.top_k),
    };
    let r = model
        .complete_text("Describe this image.", &opts)
        .map_err(|f| CaptionError::InferenceFailed(cactus_err(f)))?;
    Ok(r.json)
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
