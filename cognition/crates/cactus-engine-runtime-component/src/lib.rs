//! `cactus-engine-runtime-component` — wasm-first satisfier for
//! `host:cactus-engine@0.1.0`.
//!
//! Exports the Cactus `model` resource + its text/audio/embed
//! verbs.  Internally delegates to a thin FFI layer over the
//! forked `libcactus_wasm.a` (static-linked by `build.rs` under
//! the `cactus` cargo feature; stubbed otherwise).
//!
//! Build modes:
//! * `stub` (default) — no linkage; every call returns
//!   `ExecutionFailed("libcactus_wasm.a not linked …")`.  Workspace
//!   builds clean while the fork's kernel port
//!   (`~/git/cactus-wasm/wasip2-port`) is in progress.
//! * `cactus` — build.rs looks for `libcactus_wasm.a` under
//!   `$CACTUS_WASM_BUILD_DIR` and static-links the real engine.
//!
//! Mirror shape of `crates/needle-runtime-component`.  See
//! `docs/cactus-engine-port-plan-2026-10-09.md` for the plan.

// Native-host builds (cargo test on macOS/Linux) only pull in this
// crate's rlib: wit-bindgen output references wasm-only extern
// symbols, which the native linker can't satisfy.  Guard the whole
// component module behind `target_family = "wasm"` so that native
// gets an empty rlib and wasm32-wasip* gets the real component.
// Same pattern as `litert-runtime-component` + `tvm-runtime-component`.
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "cactus-engine-runtime-component",
            path: "wit",
            generate_all,
        });
    }

    #[used]
    #[link_section = "wasmos-provider-manifest"]
    static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
        *include_bytes!("../provider-manifest.json");

    use bindings::exports::host::cactus_engine::runtime::{
        CompleteOptions, Completion, Failure, Guest, GuestModel, Model as ModelExport,
        StreamChunk, TranscribeOptions, Transcription,
    };

    pub struct ModelRes;

    struct Component;

    const STUB_MSG: &str = "libcactus_wasm.a not linked; build cactus-engine-runtime-component with --features cactus and set CACTUS_WASM_BUILD_DIR after completing the kernel port at ~/git/cactus-wasm/wasip2-port. See docs/cactus-engine-port-plan-2026-10-09.md §W3-W5.";

    impl Guest for Component {
        type Model = ModelRes;
    }

    impl GuestModel for ModelRes {
        fn load(_bytes: Vec<u8>) -> Result<ModelExport, Failure> {
            Err(Failure::ExecutionFailed(STUB_MSG.into()))
        }
        fn load_from_path(_path: String) -> Result<ModelExport, Failure> {
            Err(Failure::ExecutionFailed(STUB_MSG.into()))
        }
        fn reset(&self) {}
        fn kinds_loaded(&self) -> u32 { 0 }
        fn complete_text(&self, _input: String, _options: CompleteOptions) -> Result<Completion, Failure> {
            Err(Failure::ExecutionFailed(STUB_MSG.into()))
        }
        fn complete_audio(&self, _pcm: Vec<f32>, _options: CompleteOptions) -> Result<Completion, Failure> {
            Err(Failure::ExecutionFailed(STUB_MSG.into()))
        }
        fn transcribe(&self, _pcm: Vec<f32>, _options: TranscribeOptions) -> Result<Transcription, Failure> {
            Err(Failure::ExecutionFailed(STUB_MSG.into()))
        }
        fn embed_text(&self, _input: String) -> Result<Vec<f32>, Failure> {
            Err(Failure::ExecutionFailed(STUB_MSG.into()))
        }
        fn embed_audio(&self, _pcm: Vec<f32>) -> Result<Vec<f32>, Failure> {
            Err(Failure::ExecutionFailed(STUB_MSG.into()))
        }
        fn stream_begin(&self, _options: TranscribeOptions) -> Result<u32, Failure> {
            Err(Failure::ExecutionFailed(STUB_MSG.into()))
        }
        fn stream_push(&self, _session_id: u32, _pcm: Vec<f32>) -> Result<StreamChunk, Failure> {
            Err(Failure::ExecutionFailed(STUB_MSG.into()))
        }
        fn stream_stop(&self, _session_id: u32) -> Result<Transcription, Failure> {
            Err(Failure::ExecutionFailed(STUB_MSG.into()))
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
