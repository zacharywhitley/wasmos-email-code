// Needle text-generation bridge.  Imports Cactus's shipped
// `cactus:needle/engine@3.0.0` and exports cognition's
// `tegmentum:ai/text-generation` seam.
//
// The bridge is intentionally thin — Cactus's `complete` is a
// non-streaming one-shot call that returns the full completion
// string.  To fit the streaming `tegmentum:ai/text-generation.generate`
// shape (which returns `list<event>`), the bridge wraps the completed
// text in a single `event::Token(text)` plus a `event::Done(stop-reason::stop-token)`.
// A future revision wires token-by-token streaming through a Needle
// callback hook when Cactus exposes one in their WIT.
//
// The caller is expected to have already `load`'d a `.cact` bundle
// into the Needle engine before invoking this component.  In the
// composed artifact, that `load` happens in the host embedder:
// the embedder stages the bundle bytes via wasi:filesystem and
// forwards to Cactus's `engine.load(bytes)`.  See the compose
// script for the preopen layout.

#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "needle-text",
        path: "../../wit",
        generate_all,
    });
}

#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::cactus::needle::engine as cactus;
use bindings::exports::tegmentum::ai::text_generation::{
    Event, Guest, SamplingOptions, StopReason,
};

struct Component;

const BUNDLE_PATH: &str = "/models/needle3/needle3.cact";

fn ensure_loaded() -> Result<(), String> {
    // Cactus's load() takes a byte list.  Read the bundle via
    // wasi:filesystem using std::fs — the composed host preopens
    // `/models/needle3/` for us.
    let bytes = std::fs::read(BUNDLE_PATH)
        .map_err(|e| format!("read {BUNDLE_PATH}: {e}"))?;
    cactus::load(&bytes).map_err(|f| format!("engine.load: [{}] {}", f.code, f.message))
}

fn ensure_init() -> Result<u32, String> {
    cactus::init(None, None, None)
        .map_err(|f| format!("engine.init: [{}] {}", f.code, f.message))
}

impl Guest for Component {
    fn generate(prompt: String, options: SamplingOptions) -> Vec<Event> {
        // Lazy load on first generate.  Idempotent — Cactus's engine
        // tolerates re-load of the same bundle (per their C API notes
        // on `needle_load`).
        if let Err(e) = ensure_loaded() {
            return vec![Event::Error(e)];
        }
        if let Err(e) = ensure_init() {
            return vec![Event::Error(e)];
        }
        let max_tokens = options.max_tokens.unwrap_or(128);
        match cactus::complete(&prompt, max_tokens) {
            Ok(text) => {
                vec![
                    Event::Token(text),
                    Event::Done(StopReason::StopToken),
                ]
            }
            Err(f) => {
                vec![Event::Error(format!("engine.complete: [{}] {}", f.code, f.message))]
            }
        }
    }

    fn embed(text: String) -> Vec<f32> {
        if let Err(_) = ensure_loaded() {
            return Vec::new();
        }
        cactus::embed(&text).unwrap_or_default()
    }
}

#[cfg(target_family = "wasm")]
bindings::export!(Component with_types_in bindings);
