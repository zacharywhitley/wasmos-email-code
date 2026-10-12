//! Slice 5d — the "real llama.cpp" sibling of
//! `cognition-text-generation-component`.
//!
//! Same `tegmentum:ai/text-generation` export, but the guest
//! dispatches through `host:llama-runtime@0.1.0` instead of the
//! in-guest `MockBackend`. Runs on any wasmtime consumer that
//! wires `cognition-llama-runtime-host` into its linker.
//!
//! # Model discovery
//!
//! The guest reads `MODEL_PATH` from wasi environment (default:
//! `/models/llm/model.gguf`) on the first invocation, loads
//! the bytes via wasi-p2 filesystem, hands them to
//! `session::load`, and caches the returned session for
//! subsequent calls. All calls after the first skip the load.
//!
//! # Build
//!
//! ```sh
//! ./scripts/build-text-generation-component-llama.sh
//! # → dist/text-generation.llama.wasm
//! ```

#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "text-generation-component-llama",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_arch = "wasm32")]
mod wasm_export {
    use std::cell::RefCell;
    use std::fs;

    use crate::bindings::exports::tegmentum::ai::text_generation as tg;
    use crate::bindings::host::llama_runtime::runtime as host;

    /// Default preopen path — a wasmtime host wiring
    /// `WasiCtxBuilder::preopened_dir(model_dir, "/models/llm", ...)`
    /// makes the model reachable at this path inside the guest.
    /// Callers who mount differently override via `MODEL_PATH`
    /// in the wasi environment.
    const DEFAULT_MODEL_PATH: &str = "/models/llm/model.gguf";

    /// Environment override for the model file location.
    const MODEL_PATH_ENV: &str = "MODEL_PATH";

    thread_local! {
        /// Cached loaded session. Lazy-initialized on the first
        /// invocation; every subsequent call reuses the handle.
        /// A wasmtime host that isolates instances per request
        /// gets a fresh thread-local per instance — matches the
        /// wasi-p2 store-per-invocation pattern.
        ///
        /// `RefCell<Option<host::Session>>` rather than
        /// `OnceCell` because we may need to reload on a
        /// mid-run environment change (a future extension) —
        /// today the OK path takes it once and holds forever.
        static SESSION: RefCell<Option<host::Session>> = const { RefCell::new(None) };
    }

    struct Component;

    impl tg::Guest for Component {
        fn generate(prompt: String, options: tg::SamplingOptions) -> Vec<tg::Event> {
            let host_options = host::SamplingOptions {
                max_tokens: options.max_tokens,
                temperature: options.temperature,
                top_p: options.top_p,
                top_k: options.top_k,
                seed: options.seed,
                stop_sequences: options.stop_sequences.unwrap_or_default(),
            };

            let call_result = with_session(|session| {
                session.generate(&prompt, &host_options)
            });

            match call_result {
                Ok(Ok(events)) => events.into_iter().map(project_event).collect(),
                Ok(Err(host_err)) => vec![tg::Event::Error(runtime_err_to_string(host_err))],
                Err(load_err) => vec![tg::Event::Error(load_err)],
            }
        }

        fn embed(text: String) -> Vec<f32> {
            let call_result = with_session(|session| session.embed(&text));
            match call_result {
                Ok(Ok(vector)) => vector,
                _ => Vec::new(),
            }
        }
    }

    /// Lazily load the model + open a session on the first call.
    /// Reuse on every subsequent call. Returns the closure's
    /// result on success, or a string describing the load
    /// failure on the first-time load path.
    fn with_session<R>(f: impl FnOnce(&host::Session) -> R) -> Result<R, String> {
        SESSION.with(|slot| {
            let mut borrow = slot.borrow_mut();
            if borrow.is_none() {
                let session = load_session()?;
                *borrow = Some(session);
            }
            // Safety: we just checked / populated the slot.
            let session_ref = borrow.as_ref().expect("session populated above");
            Ok(f(session_ref))
        })
    }

    fn load_session() -> Result<host::Session, String> {
        let path = std::env::var(MODEL_PATH_ENV)
            .unwrap_or_else(|_| DEFAULT_MODEL_PATH.to_string());
        let bytes = fs::read(&path).map_err(|e| {
            format!("failed to read model at {path:?}: {e}")
        })?;
        host::Session::load(&bytes).map_err(|e| {
            format!("host:llama-runtime session.load({path:?}) failed: {}", runtime_err_to_string(e))
        })
    }

    fn project_event(e: host::Event) -> tg::Event {
        match e {
            host::Event::Token(s) => tg::Event::Token(s),
            host::Event::Done(sr) => tg::Event::Done(project_stop_reason(sr)),
            host::Event::Error(s) => tg::Event::Error(s),
        }
    }

    fn project_stop_reason(sr: host::StopReason) -> tg::StopReason {
        match sr {
            host::StopReason::StopToken => tg::StopReason::StopToken,
            host::StopReason::MaxTokens => tg::StopReason::MaxTokens,
            host::StopReason::Cancelled => tg::StopReason::Cancelled,
            host::StopReason::OutOfCache => tg::StopReason::OutOfCache,
        }
    }

    fn runtime_err_to_string(e: host::RuntimeError) -> String {
        match e {
            host::RuntimeError::InvalidModel(m) => format!("invalid-model: {m}"),
            host::RuntimeError::InvalidInput(m) => format!("invalid-input: {m}"),
            host::RuntimeError::ExecutionFailed(m) => format!("execution-failed: {m}"),
            host::RuntimeError::Unsupported(m) => format!("unsupported: {m}"),
            host::RuntimeError::InternalError(m) => format!("internal-error: {m}"),
        }
    }

    #[cfg(target_family = "wasm")]
    crate::bindings::export!(Component with_types_in crate::bindings);
}
