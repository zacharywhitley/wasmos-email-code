//! Roadmap §2 Phase B — ggml-webgpu-consumer wasm component.
//!
//! Exports `tegmentum:cognition-llm-engine/llm-engine@0.1.0`
//! backed by the WebGPU-accelerated ggml core that arrives via
//! the imported `cognition:ggml-webgpu-consumer/backend`
//! interface (bound at wasmos-compose time to the sibling
//! `cognition:webgpu-shim/backend@0.1.0` export from the Path
//! D composed ggml module).
//!
//! Phase B (this file) — wit-bindgen Guest trait skeleton with
//! stubbed inference bodies.  `supports()` refuses every model
//! and `load()` returns Err before manufacturing any resource
//! handles, so the resource-method stubs below are unreachable
//! in Phase B.  Phase C wires libllama.a and replaces the stubs
//! with real inference.
//!
//! See DESIGN.md for the phased plan + composition shape.

#![cfg_attr(not(target_family = "wasm"), allow(dead_code))]

// libggml's `ggml-backend-reg.cpp` and `ggml-backend-dl.cpp`
// reference `dlopen` / `dlclose` / `dlsym` / `dlerror` for
// dynamic-backend loading, even when GGML_BACKEND_DL is off.
// The wasm32-wasip2 target has no dlfcn — link would fail
// unresolved.  Since we don't actually call
// `ggml_backend_load_all()` at runtime, the dl code paths
// are dead — but the linker still needs symbols to resolve.
// Provide stubs that return failure so any accidental
// dlopen call at runtime is a clean "no library loaded"
// rather than a crash.
#[cfg(all(target_family = "wasm", llama_linked))]
mod dl_stubs {
    use core::ffi::{c_char, c_int, c_void};

    #[no_mangle]
    pub unsafe extern "C" fn dlopen(_path: *const c_char, _mode: c_int) -> *mut c_void {
        core::ptr::null_mut()
    }
    #[no_mangle]
    pub unsafe extern "C" fn dlclose(_handle: *mut c_void) -> c_int { 0 }
    #[no_mangle]
    pub unsafe extern "C" fn dlsym(
        _handle: *mut c_void, _name: *const c_char,
    ) -> *mut c_void { core::ptr::null_mut() }
    #[no_mangle]
    pub unsafe extern "C" fn dlerror() -> *const c_char {
        // Static null-terminated "dlfcn not available"
        b"dlfcn not available on wasm32-wasip2\0" as *const _ as *const c_char
    }
}

// Monotonic-clock + nanosleep stubs — RETIRED 2026-10-04.
//
// These were originally added to override POSIX time/sleep APIs that
// wasi-sdk's libc routes into wasi:clocks/monotonic-clock, which hit
// a resource-identity drift against wasi-browser-clocks's export when
// composing via `wac compose`.  The pivot to wasmos-compose (via
// cognitionc plan + submit-plan) resolved that drift at the composer
// level — wac-graph registers packages by id and unifies shared types
// by reference instead of per-component.  See memory
// [[wac-compose-vs-wasmos-compose-resource-identity]].
//
// With the stubs gone, libllama uses the real wasi:clocks/monotonic-
// clock calls, which gives it accurate inference timing + proper
// cooperative yield behavior for samplers.

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "consumer",
            path: "wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::cognition_llm_engine::llm_engine::Guest as LlmEngineGuest;
    use bindings::exports::tegmentum::cognition_llm_engine::types::{
        EngineError, EngineInfo, EngineModel, ExecutionRequirements, Generation,
        GenerationError, GenerationEvent, GenerationOptions,
        Guest as TypesGuest, GuestEngineModel, GuestGeneration, GuestSession,
        LoadOptions, MemoryInfo, Message, ModelRef, Session, SessionOptions,
        SessionStats, SupportReason, SupportResult, TokenizerRef,
    };

    struct Component;

    impl TypesGuest for Component {
        // The `types` interface has no free functions — only
        // records, enums, and resources.  Guest impl is empty.
        type EngineModel = EngineModelStub;
        type Session = SessionStub;
        type Generation = GenerationStub;
    }

    impl LlmEngineGuest for Component {
        fn inspect() -> EngineInfo {
            // Phase B stub — Phase C fills formats + architectures
            // + devices + features from the linked libllama.a.
            EngineInfo {
                id: "cognition:ggml-webgpu".into(),
                version: "0.1.0-phase-b".into(),
                formats: Vec::new(),
                architectures: Vec::new(),
                devices: Vec::new(),
                features: Vec::new(),
            }
        }

        fn supports(
            _model: ModelRef,
            _requirements: ExecutionRequirements,
        ) -> SupportResult {
            // Phase B stub — every model is Unsupported until
            // Phase C wires GGUF header inspection.  Emit
            // `engine-disabled` so callers know it's a Phase-B
            // gate, not a per-model capability miss.
            SupportResult::Unsupported(vec![SupportReason::EngineDisabled])
        }

        fn load(
            artifact: Vec<u8>,
            _options: LoadOptions,
        ) -> Result<EngineModel, EngineError> {
            // Roadmap §2 Phase C: register the backend first
            // (activates WebGPU inside the composed ggml core),
            // then attempt to load the model bytes as a GGUF
            // via llama_model_load_from_buffer.
            let registered = bindings::cognition::ggml_webgpu_consumer::backend::register();
            if !registered {
                return Err(EngineError::EngineFailure(
                    "ggml-webgpu backend registration returned false — \
                     ggml_backend_webgpu_reg failed at startup".into(),
                ));
            }

            #[cfg(llama_linked)]
            {
                use core::ffi::{c_char, c_void};
                extern "C" {
                    fn llama_backend_init();
                    fn llama_model_default_params() -> LlamaModelParamsBlob;
                    fn llama_model_load_from_file(
                        path_model: *const c_char,
                        params: LlamaModelParamsBlob,
                    ) -> *mut c_void;
                    fn llama_model_free(model: *mut c_void);
                }
                // Real `struct llama_model_params` layout —
                // Rev 8 fix.  Rust previously declared this
                // as an opaque 256-byte blob and passed it
                // via sret to load_from_file.  Uninitialized
                // bytes past sizeof(struct) in the sret slot
                // could be interpreted as garbage boolean
                // flags (vocab_only, no_alloc, ...) by
                // llama.cpp's read-side, causing incorrect
                // load behavior.  The real struct forces the
                // Rust caller's alloc to match the C struct
                // size, and default_params writes ALL bytes.
                //
                // Wasm32 ABI: pointers, fn ptrs, size_t are
                // all 4 bytes.  Enum is 4 bytes.
                #[repr(C)]
                #[derive(Clone, Copy)]
                #[allow(dead_code, non_snake_case)]
                struct LlamaModelParamsBlob {
                    devices: *mut core::ffi::c_void,
                    tensor_buft_overrides: *mut core::ffi::c_void,
                    n_gpu_layers: i32,
                    split_mode: i32,
                    load_mode: i32,
                    lazy_mode: i32,
                    main_gpu: i32,
                    tensor_split: *const f32,
                    progress_callback: *mut core::ffi::c_void,
                    progress_callback_user_data: *mut core::ffi::c_void,
                    kv_overrides: *const core::ffi::c_void,
                    vocab_only: bool,
                    check_tensors: bool,
                    use_extra_bufts: bool,
                    no_host: bool,
                    no_alloc: bool,
                    load_mtp: bool,
                }

                unsafe { llama_backend_init(); }

                // Roadmap §2 Phase C.c + Rev 7 dual-mode load:
                //
                // (a) DIRECT — artifact bytes ARE the GGUF.
                //     Stage into a wasi:filesystem preopen +
                //     load_from_file.  Original path from
                //     Phase C.c.
                //
                // (b) BY-PATH — artifact bytes are the marker
                //     `tg:model/adapter-placeholder` (from
                //     `text-generation-llm-adapter`) or empty.
                //     The GGUF lives at
                //     `/models/llm/model.gguf` in a
                //     wasi:filesystem preopen, matching the
                //     sibling llama-cpp-llm-runtime-component's
                //     contract.  Load directly from that path
                //     without staging.
                //
                // The by-path mode is what the openai-server
                // integration hits: the adapter passes a
                // placeholder and the host preopens the GGUF
                // directory at `/models/llm`.
                const PLACEHOLDER_ARTIFACT: &[u8] = b"tg:model/adapter-placeholder";
                const WELL_KNOWN_MODEL_PATH: &str = "/models/llm/model.gguf";
                let by_path_mode =
                    artifact.is_empty() || artifact == PLACEHOLDER_ARTIFACT;

                let path: String;
                if by_path_mode {
                    // Rev 8 investigation — direct load from
                    // the pre-existing /models/llm/model.gguf
                    // through llama.cpp's mmap-via-wasi
                    // reproducibly hits `decode: cannot decode
                    // batches with this context / invalid
                    // token[0] = 1` errors even though the same
                    // GGUF loaded via direct-artifact mode (write
                    // to staging, load_from_file on freshly-
                    // written path) works.  Root cause suspected
                    // to be llama.cpp's mmap of a foreign
                    // preopen not correctly seeing tensor pages.
                    //
                    // Workaround: unify with direct-artifact by
                    // READING the pre-existing file into memory
                    // via wasi:filesystem, then chunk-write into
                    // our own staging preopen and load from
                    // there.  Same load path as direct-artifact,
                    // just with the artifact bytes coming from
                    // the /models/llm preopen instead of the
                    // caller.  Extra RAM cost equal to model
                    // size (~140 MB for SmolLM2) but that's
                    // load-time only and reclaimed after
                    // llama_model_load_from_file returns.
                    use bindings::wasi::filesystem::types::{
                        DescriptorFlags, OpenFlags, PathFlags,
                    };
                    let dirs = bindings::wasi::filesystem::preopens::get_directories();
                    let host_preopen = dirs.iter().find(|(_, name)|
                        name.starts_with("/models/llm") || name.contains("/models/llm")
                    );
                    let (host_dir, _host_prefix) = match host_preopen {
                        Some(pair) => pair,
                        None => {
                            return Err(EngineError::EngineFailure(
                                "ggml-webgpu-consumer by-path: /models/llm preopen not found".into(),
                            ));
                        }
                    };
                    let source_file = match host_dir.open_at(
                        PathFlags::empty(),
                        "model.gguf",
                        OpenFlags::empty(),
                        DescriptorFlags::READ,
                    ) {
                        Ok(f) => f,
                        Err(e) => return Err(EngineError::EngineFailure(
                            format!("open /models/llm/model.gguf: {e:?}"),
                        )),
                    };
                    let stat = match source_file.stat() {
                        Ok(s) => s,
                        Err(e) => return Err(EngineError::EngineFailure(
                            format!("stat /models/llm/model.gguf: {e:?}"),
                        )),
                    };
                    let mut bytes: Vec<u8> = Vec::with_capacity(stat.size as usize);
                    let mut offset: u64 = 0;
                    while offset < stat.size {
                        let want = 64u64 * 1024;
                        let (chunk, eof) = match source_file.read(want, offset) {
                            Ok(pair) => pair,
                            Err(e) => return Err(EngineError::EngineFailure(
                                format!("read /models/llm/model.gguf @ {offset}: {e:?}"),
                            )),
                        };
                        bytes.extend_from_slice(&chunk);
                        offset += chunk.len() as u64;
                        if eof { break; }
                    }
                    // Stage into the /models/llm preopen itself
                    // (host must have preopened as ReadWrite).
                    // Write under a different name so we don't
                    // overwrite the source model.gguf.
                    let stem = "ggml-webgpu-consumer-staged.gguf";
                    let staged = match host_dir.open_at(
                        PathFlags::empty(),
                        stem,
                        OpenFlags::CREATE | OpenFlags::TRUNCATE,
                        DescriptorFlags::WRITE | DescriptorFlags::READ,
                    ) {
                        Ok(f) => f,
                        Err(e) => return Err(EngineError::EngineFailure(
                            format!("by-path staging open: {e:?} — \
                             host preopen for /models/llm must be ReadWrite"),
                        )),
                    };
                    const CHUNK: usize = 64 * 1024;
                    let mut write_off: u64 = 0;
                    for chunk in bytes.chunks(CHUNK) {
                        if let Err(e) = staged.write(chunk, write_off) {
                            return Err(EngineError::EngineFailure(
                                format!("by-path staging write: {e:?}"),
                            ));
                        }
                        write_off += chunk.len() as u64;
                    }
                    // Rev 8 sanity — verify the source read
                    // + staged write matches the file size
                    // reported by stat().  If wasi:filesystem's
                    // read returns EOF early (a real bug in
                    // some wasi impls), we'd otherwise load
                    // a TRUNCATED GGUF whose header parses OK
                    // but whose tensor data is missing —
                    // producing exactly the "cannot decode"
                    // symptom.
                    if (bytes.len() as u64) != stat.size {
                        return Err(EngineError::EngineFailure(
                            format!(
                                "by-path source read short: got {} bytes, stat.size={} \
                                 (wasi:filesystem/read returned EOF early)",
                                bytes.len(),
                                stat.size,
                            ),
                        ));
                    }
                    if write_off != stat.size {
                        return Err(EngineError::EngineFailure(
                            format!(
                                "by-path staged write short: wrote {write_off} bytes, \
                                 stat.size={} (wasi:filesystem/write bug)",
                                stat.size,
                            ),
                        ));
                    }
                    eprintln!(
                        "[ggml-webgpu-consumer] Rev 8 staged {} bytes → {}",
                        stat.size,
                        stem,
                    );
                    // /models/llm is the preopen name; the
                    // staged file lives at {name}/{stem}.
                    let host_prefix = dirs.iter()
                        .find(|(_, name)| name.contains("/models/llm"))
                        .map(|(_, name)| name.clone())
                        .unwrap_or_else(|| "/models/llm".to_string());
                    path = format!("{host_prefix}/{stem}");
                } else {
                    // Direct-artifact mode — stage the bytes.
                    let dirs = bindings::wasi::filesystem::preopens::get_directories();
                    let Some((dir, prefix)) = dirs.first() else {
                        return Err(EngineError::EngineFailure(
                            "ggml-webgpu-consumer: no wasi:filesystem \
                             preopens available for GGUF staging".into(),
                        ));
                    };
                    let stem = "ggml-webgpu-consumer-model.gguf";
                    use bindings::wasi::filesystem::types::{
                        DescriptorFlags, OpenFlags, PathFlags,
                    };
                    let file = match dir.open_at(
                        PathFlags::empty(),
                        stem,
                        OpenFlags::CREATE | OpenFlags::TRUNCATE,
                        DescriptorFlags::WRITE | DescriptorFlags::READ,
                    ) {
                        Ok(f) => f,
                        Err(e) => return Err(EngineError::EngineFailure(
                            format!("ggml-webgpu-consumer: open staging file: {e:?}"),
                        )),
                    };
                    const CHUNK: usize = 64 * 1024;
                    let mut offset: u64 = 0;
                    for chunk in artifact.chunks(CHUNK) {
                        if let Err(e) = file.write(chunk, offset) {
                            return Err(EngineError::EngineFailure(
                                format!("ggml-webgpu-consumer: write staging file: {e:?}"),
                            ));
                        }
                        offset += chunk.len() as u64;
                    }
                    path = format!("{prefix}/{stem}");
                }
                let c_path = match std::ffi::CString::new(path.as_str()) {
                    Ok(s) => s,
                    Err(_) => return Err(EngineError::EngineFailure(
                        "ggml-webgpu-consumer: path contains NUL byte".into(),
                    )),
                };
                let model_ptr = unsafe {
                    let mut params = llama_model_default_params();
                    // Rev 8 safety — force-clear all boolean
                    // flags so the model loads with full
                    // tensor data (no vocab_only shortcut, no
                    // no_alloc metadata-only mode).  Belt-and-
                    // braces even though default_params
                    // SHOULD have set them to false.
                    params.vocab_only = false;
                    params.check_tensors = false;
                    params.no_alloc = false;
                    params.no_host = false;
                    llama_model_load_from_file(c_path.as_ptr(), params)
                };
                if model_ptr.is_null() {
                    return Err(EngineError::UnsupportedModel(format!(
                        "llama_model_load_from_file returned null for {path} — \
                         not a valid GGUF or unsupported architecture (by_path_mode={by_path_mode})",
                    )));
                }
                eprintln!(
                    "[ggml-webgpu-consumer] load OK: path={path} by_path_mode={by_path_mode} \
                     artifact_len={} model_ptr={:p}",
                    artifact.len(),
                    model_ptr,
                );
                // Roadmap §2 Phase C.d: wrap model_ptr in a
                // real EngineModel resource.  wit-bindgen
                // manages lifetime; EngineModelStub::Drop
                // frees the model.
                Ok(EngineModel::new(EngineModelStub {
                    model_ptr: std::rc::Rc::new(LlamaModelPtr(model_ptr)),
                }))
            }

            #[cfg(not(llama_linked))]
            {
                let _ = artifact;
                Err(EngineError::EngineFailure(
                    "ggml-webgpu-consumer Phase C not wired: set \
                     LLAMA_LIB_DIR to enable libllama.a link".into(),
                ))
            }
        }
    }

    /// Newtype wrapper for the `*mut c_void` llama_model
    /// pointer.  Send-safe because llama.cpp's model handles
    /// are immutable after load (per llama.cpp docs).  Drop
    /// impl calls llama_model_free.
    ///
    /// `#[cfg(not(llama_linked))]` builds have zero-sized
    /// stubs so the Phase B stub path still compiles.
    #[cfg(llama_linked)]
    pub struct LlamaModelPtr(pub *mut core::ffi::c_void);
    #[cfg(not(llama_linked))]
    pub struct LlamaModelPtr;

    #[cfg(llama_linked)]
    unsafe impl Send for LlamaModelPtr {}
    #[cfg(llama_linked)]
    unsafe impl Sync for LlamaModelPtr {}

    #[cfg(llama_linked)]
    impl Drop for LlamaModelPtr {
        fn drop(&mut self) {
            extern "C" {
                fn llama_model_free(model: *mut core::ffi::c_void);
            }
            if !self.0.is_null() {
                unsafe { llama_model_free(self.0); }
            }
        }
    }

    /// The EngineModel resource — one per successful load().
    /// Rev 10 — model_ptr wrapped in Rc so SessionStub can
    /// hold a strong reference and prevent llama_model_free
    /// from running while a Session (and its ctx) still
    /// references model tensors.  The composed-guest
    /// adapter (text-generation-llm-adapter) drops model +
    /// session as soon as it obtains a Generation; keeping
    /// the ctx alive is not enough because the ctx
    /// internally holds pointers into the model's tensor
    /// data.
    pub struct EngineModelStub {
        pub model_ptr: std::rc::Rc<LlamaModelPtr>,
    }

    impl GuestEngineModel for EngineModelStub {
        fn create_session(
            &self,
            _options: SessionOptions,
        ) -> Result<Session, EngineError> {
            #[cfg(llama_linked)]
            {
                extern "C" {
                    fn llama_context_default_params() -> LlamaContextParamsBlob;
                    fn llama_new_context_with_model(
                        model: *mut core::ffi::c_void,
                        params: LlamaContextParamsBlob,
                    ) -> *mut core::ffi::c_void;
                }
                // Real struct — matches
                // `struct llama_context_params` in llama.h.
                // On wasm32 with 4-byte pointers, fn ptrs,
                // and size_t=u32, the packing is:
                //   9 × 4B (n_ctx..n_threads_batch) = 36
                //   5 × 4B (5 enums: ctx_type..flash_attn_type) = 20
                //   6 × 4B (float rope_freq_*..yarn_beta_slow) = 24
                //   1 × 4B u32 yarn_orig_ctx = 4
                //   1 × 4B float defrag_thold = 4
                //   1 × 4B fn ptr cb_eval = 4
                //   1 × 4B void* cb_eval_user_data = 4
                //   2 × 4B (enum type_k, type_v) = 8
                //   1 × 4B fn ptr abort_callback = 4
                //   1 × 4B void* abort_callback_data = 4
                //   6 × 1B bool + 2B pad = 8
                //   1 × 4B void* samplers = 4
                //   1 × 4B size_t n_samplers = 4
                //   1 × 4B void* ctx_other = 4
                // Total = 132 bytes on wasm32.
                //
                // Rev 8 fix — Rust used to declare this as an
                // opaque 512-byte blob.  Passing the 512-byte
                // blob back through the sret ABI to
                // llama_new_context_with_model can leave the
                // pooling_type / attention_type / booleans
                // fields with garbage from adjacent stack —
                // llama.cpp then thinks the context wants
                // pooling (encoder-style), and llama_decode
                // fails with `cannot decode batches with this
                // context (calling encode() instead)`.
                //
                // With the real 132-byte struct, the Rust
                // caller's alloc matches the C struct size
                // and default_params writes ALL bytes,
                // including the booleans and enums.  No
                // garbage.
                #[repr(C)]
                #[derive(Clone, Copy)]
                #[allow(dead_code, non_snake_case)]
                struct LlamaContextParamsBlob {
                    n_ctx: u32,
                    n_batch: u32,
                    n_ubatch: u32,
                    n_seq_max: u32,
                    n_rs_seq: u32,
                    n_outputs_max: u32,
                    n_outputs_max_per_seq: u32,
                    n_threads: i32,
                    n_threads_batch: i32,
                    ctx_type: i32,
                    rope_scaling_type: i32,
                    pooling_type: i32,
                    attention_type: i32,
                    flash_attn_type: i32,
                    rope_freq_base: f32,
                    rope_freq_scale: f32,
                    yarn_ext_factor: f32,
                    yarn_attn_factor: f32,
                    yarn_beta_fast: f32,
                    yarn_beta_slow: f32,
                    yarn_orig_ctx: u32,
                    defrag_thold: f32,
                    cb_eval: *mut core::ffi::c_void,
                    cb_eval_user_data: *mut core::ffi::c_void,
                    type_k: i32,
                    type_v: i32,
                    abort_callback: *mut core::ffi::c_void,
                    abort_callback_data: *mut core::ffi::c_void,
                    embeddings: bool,
                    offload_kqv: bool,
                    no_perf: bool,
                    op_offload: bool,
                    swa_full: bool,
                    kv_unified: bool,
                    samplers: *mut core::ffi::c_void,
                    n_samplers: u32,
                    ctx_other: *mut core::ffi::c_void,
                }

                let ctx = unsafe {
                    let mut params = llama_context_default_params();
                    // Rev 9 — force safe values for every field
                    // that could put the context into a broken
                    // state.  Diagnostic runs with the composed
                    // guest showed `n_ctx=2081752` (garbage)
                    // which meant either default_params isn't
                    // being called (Rust ABI mismatch on the
                    // sret return) or my struct layout is off.
                    // Set every field explicitly so we don't
                    // depend on default_params at all.
                    params.n_ctx = 2048;
                    params.n_batch = 512;
                    params.n_ubatch = 512;
                    params.n_seq_max = 1;
                    params.n_rs_seq = 0;
                    params.n_outputs_max = 0;
                    params.n_outputs_max_per_seq = 0;
                    params.n_threads = 1;
                    params.n_threads_batch = 1;
                    params.ctx_type = 0;                // default
                    params.rope_scaling_type = -1;      // UNSPECIFIED
                    params.pooling_type = -1;           // UNSPECIFIED
                    params.attention_type = -1;         // UNSPECIFIED
                    params.flash_attn_type = -1;        // UNSPECIFIED
                    params.rope_freq_base = 0.0;
                    params.rope_freq_scale = 0.0;
                    params.yarn_ext_factor = -1.0;
                    params.yarn_attn_factor = 1.0;
                    params.yarn_beta_fast = 32.0;
                    params.yarn_beta_slow = 1.0;
                    params.yarn_orig_ctx = 0;
                    params.defrag_thold = -1.0;
                    params.cb_eval = core::ptr::null_mut();
                    params.cb_eval_user_data = core::ptr::null_mut();
                    params.type_k = 1;                  // GGML_TYPE_F16
                    params.type_v = 1;                  // GGML_TYPE_F16
                    params.abort_callback = core::ptr::null_mut();
                    params.abort_callback_data = core::ptr::null_mut();
                    params.embeddings = false;
                    params.offload_kqv = true;
                    params.no_perf = true;
                    params.op_offload = true;
                    params.swa_full = false;
                    params.kv_unified = false;
                    params.samplers = core::ptr::null_mut();
                    params.n_samplers = 0;
                    params.ctx_other = core::ptr::null_mut();
                    llama_new_context_with_model(self.model_ptr.0, params)
                };
                if ctx.is_null() {
                    return Err(EngineError::EngineFailure(
                        "llama_new_context_with_model returned null".into(),
                    ));
                }
                Ok(Session::new(SessionStub {
                    ctx: std::rc::Rc::new(LlamaContextPtr(ctx)),
                    _model_keep_alive: std::rc::Rc::clone(&self.model_ptr),
                    prev_tokens: std::rc::Rc::new(core::cell::RefCell::new(Vec::new())),
                }))
            }
            #[cfg(not(llama_linked))]
            {
                Err(EngineError::EngineFailure(
                    "Phase B stub — no libllama link".into(),
                ))
            }
        }

        fn memory_usage(&self) -> MemoryInfo {
            // §2 Phase C.d Rev 2 — llama.cpp exposes two model-
            // level sizing calls: `llama_model_size(model)` for
            // total weight bytes, `llama_model_n_params(model)`
            // for parameter count.  The parameter count doesn't
            // fit any WIT slot directly (weights is bytes, not
            // params), so we only route the byte total.  Kernel /
            // KV / GPU-buffer classes are session-level and
            // stay `None` at the model layer.
            #[cfg(llama_linked)]
            {
                use core::ffi::c_void;
                extern "C" {
                    fn llama_model_size(model: *const c_void) -> u64;
                }
                let bytes = unsafe {
                    let ptr = self.model_ptr.0 as *const c_void;
                    if ptr.is_null() {
                        None
                    } else {
                        Some(llama_model_size(ptr))
                    }
                };
                return MemoryInfo {
                    weights: bytes,
                    kernels: None,
                    kv_cache: None,
                    temporary: None,
                    gpu_buffers: None,
                    tokenizer: None,
                };
            }
            #[cfg(not(llama_linked))]
            MemoryInfo {
                weights: None,
                kernels: None,
                kv_cache: None,
                temporary: None,
                gpu_buffers: None,
                tokenizer: None,
            }
        }

        fn tokenizer(&self) -> TokenizerRef {
            // §2 Phase C.d Rev 2 — llama.cpp stores the tokenizer
            // family under the GGUF metadata key
            // `tokenizer.ggml.model` (values like "llama", "gpt2",
            // "bert", "sentencepiece", ...).  Query it via
            // `llama_model_meta_val_str` and route into a
            // Cognition-shaped TRI so downstream callers can
            // pick a matching tokenizer plug.  Falls back to
            // the "unknown" TRI when the key is absent or the
            // buffer overflows.
            #[cfg(llama_linked)]
            {
                use core::ffi::{c_char, c_void};
                extern "C" {
                    fn llama_model_meta_val_str(
                        model: *const c_void,
                        key: *const c_char,
                        buf: *mut c_char,
                        buf_size: usize,
                    ) -> i32;
                }
                let ptr = self.model_ptr.0 as *const c_void;
                if ptr.is_null() {
                    return TokenizerRef {
                        tri: "tg:tokenizer/ggml-webgpu-consumer/unknown@0.0.0".into(),
                    };
                }
                let key = b"tokenizer.ggml.model\0";
                let mut buf = vec![0u8; 128];
                let n = unsafe {
                    llama_model_meta_val_str(
                        ptr,
                        key.as_ptr() as *const c_char,
                        buf.as_mut_ptr() as *mut c_char,
                        buf.len(),
                    )
                };
                let tri = if n > 0 && (n as usize) < buf.len() {
                    buf.truncate(n as usize);
                    let s: String = buf
                        .iter()
                        .filter(|b| **b != 0)
                        .map(|b| *b as char)
                        .collect();
                    format!("tg:tokenizer/ggml-webgpu-consumer/{s}@1.0.0")
                } else {
                    "tg:tokenizer/ggml-webgpu-consumer/unknown@0.0.0".into()
                };
                return TokenizerRef { tri };
            }
            #[cfg(not(llama_linked))]
            TokenizerRef {
                tri: "tg:tokenizer/ggml-webgpu-consumer/unknown@0.0.0".into(),
            }
        }
    }

    /// Newtype wrapper for the *mut c_void llama_context.
    #[cfg(llama_linked)]
    pub struct LlamaContextPtr(pub *mut core::ffi::c_void);
    #[cfg(not(llama_linked))]
    pub struct LlamaContextPtr;

    #[cfg(llama_linked)]
    unsafe impl Send for LlamaContextPtr {}
    #[cfg(llama_linked)]
    unsafe impl Sync for LlamaContextPtr {}

    #[cfg(llama_linked)]
    impl Drop for LlamaContextPtr {
        fn drop(&mut self) {
            extern "C" {
                fn llama_free(ctx: *mut core::ffi::c_void);
            }
            if !self.0.is_null() {
                unsafe { llama_free(self.0); }
            }
        }
    }

    pub struct SessionStub {
        // Rev 10 — Rc<LlamaContextPtr> + Rc<LlamaModelPtr>.
        // Rationale: the composed-guest adapter
        // (text-generation-llm-adapter) EXPLICITLY drops
        // BOTH `model` and `session` as soon as it obtains
        // the Generation resource.  Consumer-side must own
        // the ctx-and-model coupling internally per the
        // WIT contract.  Wrapping both in Rc lets
        // SessionStub + GenerationStub hold parallel strong
        // references; llama_free / llama_model_free run
        // exactly once when the last Rc drops.
        #[cfg(llama_linked)]
        pub ctx: std::rc::Rc<LlamaContextPtr>,
        #[cfg(llama_linked)]
        pub _model_keep_alive: std::rc::Rc<LlamaModelPtr>,
        #[cfg(llama_linked)]
        pub prev_tokens: std::rc::Rc<core::cell::RefCell<Vec<i32>>>,
    }

    // Roadmap §2 Phase C.d Rev 2 — real llama.cpp FFI surface.
    // Signatures MUST match llama.h in the linked libllama.a
    // (fork build at
    // `path_d_upstream_staging_2026_09_16`).  Layout is wasm32
    // C ABI: pointers 4 bytes, structs > 16 bytes returned via
    // sret which Rust extern "C" handles automatically.
    #[cfg(llama_linked)]
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct LlamaBatch {
        pub n_tokens: i32,
        pub token: *mut i32,           // llama_token = int32_t
        pub embd: *mut f32,
        pub pos: *mut i32,             // llama_pos = int32_t
        pub n_seq_id: *mut i32,
        pub seq_id: *mut *mut i32,     // llama_seq_id ** — array of ptrs
        pub logits: *mut i8,
    }

    // llama_sampler_chain_params in llama.h is exactly one
    // C bool (no_perf).  Match the actual layout — the wasm32
    // C ABI returns a 1-byte struct as an i32 scalar, not
    // via sret, so a 16-byte opaque blob mismatches the
    // libllama.a-exported signature and triggers wasmtime's
    // signature_mismatch trap at call time.
    #[cfg(llama_linked)]
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct LlamaSamplerChainParamsBlob { pub no_perf: bool }

    #[cfg(llama_linked)]
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct LlamaPerfContextData {
        pub t_start_ms: f64,
        pub t_load_ms: f64,
        pub t_p_eval_ms: f64,
        pub t_eval_ms: f64,
        pub n_p_eval: i32,
        pub n_eval: i32,
        pub n_reused: i32,
    }

    // Roadmap §2 Phase C.d Rev 3 — chat template rendering
    // support.  We don't implement a full Jinja parser here —
    // just detect the well-known template families that ship
    // with instruct-tuned models and emit their canonical
    // prompt format directly.  Models without a chat template
    // (base LMs like TinyStories) fall through to raw
    // concatenation.
    #[cfg(llama_linked)]
    #[derive(Copy, Clone, PartialEq, Eq)]
    pub enum TemplateFormat {
        None,
        Llama3,
        ChatML,
    }

    /// Pull `tokenizer.chat_template` from the GGUF's metadata
    /// via llama_model_meta_val_str.  Returns None when the
    /// key is missing (base LMs, non-instruct models).
    #[cfg(llama_linked)]
    pub fn fetch_chat_template(
        model: *const core::ffi::c_void,
    ) -> Option<String> {
        extern "C" {
            fn llama_model_meta_val_str(
                model: *const core::ffi::c_void,
                key: *const core::ffi::c_char,
                buf: *mut core::ffi::c_char,
                buf_size: usize,
            ) -> i32;
        }
        // 8 KiB is plenty for every real chat template — the
        // Llama-3-Instruct template is ~450 bytes, ChatML
        // ~120 bytes.  A caller who ships a really unusual
        // template with a multi-KB body can grow this later.
        let key = b"tokenizer.chat_template\0";
        let mut buf: Vec<u8> = vec![0u8; 8192];
        let n = unsafe {
            llama_model_meta_val_str(
                model,
                key.as_ptr() as *const core::ffi::c_char,
                buf.as_mut_ptr() as *mut core::ffi::c_char,
                buf.len(),
            )
        };
        if n < 0 { return None; }
        buf.truncate(n as usize);
        String::from_utf8(buf).ok()
    }

    /// Match a chat template string against the known family
    /// signatures.  Detection is a substring check of the
    /// distinctive delimiter tokens — cheaper than parsing
    /// the Jinja template and adequate for the models we
    /// actually ship (Llama-3-Instruct family, ChatML-style
    /// Qwen/Yi/etc.).
    #[cfg(llama_linked)]
    pub fn detect_template_format(template: Option<&str>) -> TemplateFormat {
        let Some(t) = template else { return TemplateFormat::None };
        if t.contains("<|start_header_id|>") {
            TemplateFormat::Llama3
        } else if t.contains("<|im_start|>") {
            TemplateFormat::ChatML
        } else {
            TemplateFormat::None
        }
    }

    impl GuestSession for SessionStub {
        fn generate(
            &self,
            messages: Vec<Message>,
            options: GenerationOptions,
        ) -> Result<Generation, GenerationError> {
            #[cfg(llama_linked)]
            {
                use bindings::exports::tegmentum
                    ::cognition_llm_engine::types::{Content, Role};

                // Fetch model + vocab from the context so we
                // don't need EngineModel access here.
                extern "C" {
                    fn llama_get_model(
                        ctx: *const core::ffi::c_void,
                    ) -> *const core::ffi::c_void;
                    fn llama_model_get_vocab(
                        model: *const core::ffi::c_void,
                    ) -> *const core::ffi::c_void;
                    fn llama_vocab_eos(
                        vocab: *const core::ffi::c_void,
                    ) -> i32;
                }

                // Rev 3 chat template: pull `tokenizer.chat_
                // template` from GGUF metadata, detect known
                // format families (Llama-3-Instruct,
                // ChatML/Qwen-style), and render messages
                // accordingly.  Base models with no template
                // (like TinyStories) fall through to raw
                // concatenation — same shape Rev 2 shipped.
                let ctx = self.ctx.0;
                if ctx.is_null() {
                    return Err(GenerationError::EngineFailure(
                        "SessionStub.generate: ctx is null".into(),
                    ));
                }
                let model = unsafe { llama_get_model(ctx) };
                if model.is_null() {
                    return Err(GenerationError::EngineFailure(
                        "llama_get_model returned null".into(),
                    ));
                }
                let template = fetch_chat_template(model);

                let role_str = |r: &Role| -> &'static str {
                    match r {
                        Role::System    => "system",
                        Role::User      => "user",
                        Role::Assistant => "assistant",
                        Role::Tool      => "tool",
                        _               => "user",
                    }
                };

                // Rev 6 — Jinja template rendering via
                // minijinja 2.5.  For any GGUF whose
                // `tokenizer.chat_template` metadata is a
                // Jinja template (Qwen, Mistral, Phi-2,
                // Llama-3-Instruct, ChatML, DeepSeek, ...) the
                // template drives rendering directly.  Only
                // base LMs with no chat_template fall through
                // to raw concatenation.
                //
                // Rev 3's substring-detection paths (Llama-3,
                // ChatML) are kept as fallback for cases
                // where minijinja render fails — some real-
                // world templates hit corners of Jinja that
                // minijinja doesn't cover.
                let mut prompt = String::new();
                let mut used_jinja = false;
                if let Some(t) = &template {
                    // Build the messages context as JSON.
                    let ctx_msgs: Vec<serde_json::Value> = messages
                        .iter()
                        .map(|m| {
                            let mut text = String::new();
                            for c in &m.content {
                                if let Content::Text(tt) = c { text.push_str(tt); }
                            }
                            serde_json::json!({
                                "role":    role_str(&m.role),
                                "content": text,
                            })
                        })
                        .collect();
                    let ctx = serde_json::json!({
                        "messages": ctx_msgs,
                        "add_generation_prompt": true,
                    });
                    let mut env = minijinja::Environment::new();
                    // Strip trim-related exceptions minijinja
                    // by default rejects.  Real chat templates
                    // rely on whitespace stripping.
                    if let Ok(rendered) = env
                        .render_str(t, ctx)
                    {
                        prompt = rendered;
                        used_jinja = true;
                    } else {
                        // Some templates use Jinja features
                        // minijinja doesn't cover (raise
                        // exceptions, non-standard filters);
                        // register template + retry with lax
                        // mode.  If that ALSO fails, fall
                        // through to substring rendering.
                        env.set_lstrip_blocks(true);
                        env.set_trim_blocks(true);
                        if let Ok(rendered) = env
                            .render_str(t, serde_json::json!({
                                "messages": ctx_msgs,
                                "add_generation_prompt": true,
                            }))
                        {
                            prompt = rendered;
                            used_jinja = true;
                        }
                    }
                }
                if !used_jinja {
                    let format = detect_template_format(template.as_deref());
                    match format {
                        TemplateFormat::Llama3 => {
                            for msg in &messages {
                                let mut text = String::new();
                                for c in &msg.content {
                                    if let Content::Text(t) = c { text.push_str(t); }
                                }
                                prompt.push_str("<|start_header_id|>");
                                prompt.push_str(role_str(&msg.role));
                                prompt.push_str("<|end_header_id|>\n\n");
                                prompt.push_str(&text);
                                prompt.push_str("<|eot_id|>");
                            }
                            prompt.push_str("<|start_header_id|>assistant<|end_header_id|>\n\n");
                        }
                        TemplateFormat::ChatML => {
                            for msg in &messages {
                                let mut text = String::new();
                                for c in &msg.content {
                                    if let Content::Text(t) = c { text.push_str(t); }
                                }
                                prompt.push_str("<|im_start|>");
                                prompt.push_str(role_str(&msg.role));
                                prompt.push('\n');
                                prompt.push_str(&text);
                                prompt.push_str("<|im_end|>\n");
                            }
                            prompt.push_str("<|im_start|>assistant\n");
                        }
                        TemplateFormat::None => {
                            for msg in &messages {
                                for c in &msg.content {
                                    if let Content::Text(t) = c {
                                        if !prompt.is_empty() { prompt.push('\n'); }
                                        prompt.push_str(t);
                                    }
                                }
                            }
                        }
                    }
                }

                // Rev 6 — parse_special is true when we've
                // used ANY templating path (Jinja OR Rev 3
                // substring detection).  Both cases inject
                // special-token delimiters that must
                // tokenize as single IDs.
                let force_parse_special = template.is_some();

                // Vocab access + rest of the flow needs a
                // second extern block because we can't declare
                // it before the template lookup above.
                extern "C" {
                    fn llama_tokenize(
                        vocab: *const core::ffi::c_void,
                        text: *const core::ffi::c_char,
                        text_len: i32,
                        tokens: *mut i32,
                        n_tokens_max: i32,
                        add_special: bool,
                        parse_special: bool,
                    ) -> i32;
                    fn llama_sampler_chain_default_params(
                    ) -> LlamaSamplerChainParamsBlob;
                    fn llama_sampler_chain_init(
                        params: LlamaSamplerChainParamsBlob,
                    ) -> *mut core::ffi::c_void;
                    fn llama_sampler_chain_add(
                        chain: *mut core::ffi::c_void,
                        smpl: *mut core::ffi::c_void,
                    );
                    fn llama_sampler_init_top_k(k: i32) -> *mut core::ffi::c_void;
                    fn llama_sampler_init_temp(t: f32) -> *mut core::ffi::c_void;
                    fn llama_sampler_init_dist(seed: u32) -> *mut core::ffi::c_void;
                    fn llama_sampler_init_greedy() -> *mut core::ffi::c_void;
                }

                let vocab = unsafe { llama_model_get_vocab(model) };
                if vocab.is_null() {
                    return Err(GenerationError::EngineFailure(
                        "llama_model_get_vocab returned null".into(),
                    ));
                }
                let eos = unsafe { llama_vocab_eos(vocab) };

                // Tokenize the prompt. First call sizes the
                // buffer via negative-return contract:
                // returns -N meaning "need N tokens buffer".
                //
                // `parse_special` is TRUE when we're using a
                // known chat template — the Llama-3 / ChatML
                // delimiters we emit in the render pass MUST
                // tokenize as their proper single-token IDs
                // (`<|im_end|>` → one token, not five text
                // tokens).  For the None fallback we keep it
                // false so accidental delimiter-looking user
                // content stays plain text.
                // Rev 6 — parse_special is set upstream when
                // ANY templating path was used (Jinja render
                // OR Rev 3 substring detection).
                let parse_special = force_parse_special;
                let prompt_bytes = prompt.as_bytes();
                let mut tokens: Vec<i32> = vec![0; prompt.len().max(4)];
                let n = unsafe {
                    llama_tokenize(
                        vocab,
                        prompt_bytes.as_ptr() as *const core::ffi::c_char,
                        prompt_bytes.len() as i32,
                        tokens.as_mut_ptr(),
                        tokens.len() as i32,
                        true,   // add BOS
                        parse_special,
                    )
                };
                let n_tokens = if n < 0 {
                    // Reallocate to the required size and retry.
                    tokens.resize((-n) as usize, 0);
                    unsafe {
                        llama_tokenize(
                            vocab,
                            prompt_bytes.as_ptr() as *const core::ffi::c_char,
                            prompt_bytes.len() as i32,
                            tokens.as_mut_ptr(),
                            tokens.len() as i32,
                            true,
                            parse_special,
                        )
                    }
                } else { n };
                if n_tokens <= 0 {
                    return Err(GenerationError::EngineFailure(
                        format!("llama_tokenize failed: {n_tokens} for prompt ({} bytes): {:?}",
                            prompt_bytes.len(),
                            core::str::from_utf8(prompt_bytes).unwrap_or("<non-utf8>")),
                    ));
                }
                tokens.truncate(n_tokens as usize);
                eprintln!(
                    "[ggml-webgpu-consumer] tokenized {} bytes to {} tokens; template={} format={:?}",
                    prompt_bytes.len(),
                    n_tokens,
                    if template.is_some() { "yes" } else { "no" },
                    if used_jinja { "jinja" } else { "fallback" },
                );

                // Roadmap §2 Phase C.d Rev 4 — KV cache reuse
                // across turns.  Find the longest common prefix
                // between the freshly-tokenized prompt and the
                // Session's history.  Trim the KV cache to that
                // position and hand Generation only the divergent
                // suffix to decode.  For the FIRST generate()
                // call on a session, prev_tokens is empty and
                // common_prefix_len is 0 (no trim, decode all).
                let common_prefix_len = {
                    let prev = self.prev_tokens.borrow();
                    let mut k = 0usize;
                    let cap = core::cmp::min(prev.len(), tokens.len());
                    while k < cap && prev[k] == tokens[k] { k += 1; }
                    k
                };
                let prev_len = self.prev_tokens.borrow().len();
                if prev_len > common_prefix_len {
                    extern "C" {
                        fn llama_get_memory(
                            ctx: *const core::ffi::c_void,
                        ) -> *mut core::ffi::c_void;
                        fn llama_memory_seq_rm(
                            mem: *mut core::ffi::c_void,
                            seq_id: i32,
                            p0: i32,
                            p1: i32,
                        ) -> bool;
                    }
                    unsafe {
                        let mem = llama_get_memory(ctx);
                        if !mem.is_null() {
                            let _ = llama_memory_seq_rm(
                                mem, 0, common_prefix_len as i32, -1,
                            );
                        }
                    }
                    self.prev_tokens.borrow_mut().truncate(common_prefix_len);
                }
                // The Generation resource decodes only the
                // divergent suffix.  The first `common_prefix_len`
                // tokens are already in the KV cache — we
                // shouldn't re-decode them.
                let suffix: Vec<i32> = tokens[common_prefix_len..].to_vec();
                if suffix.is_empty() {
                    // The new prompt exactly matches the KV
                    // history — nothing to prefill.  We still
                    // need to sample from the current KV state,
                    // so hand Generation a sentinel single-token
                    // batch to feed on the next() call.  This
                    // path is rare (repeat-of-last-turn edge
                    // case) but shouldn't hang.
                    //
                    // Simplest correct behavior: decode nothing;
                    // sample directly from the current logits.
                    // GenerationStub already samples-then-decodes
                    // when `prompt_processed = true` and there's
                    // a pending_token, so we set that up as if
                    // the last prev token was just decoded.
                }
                // Append the suffix to prev_tokens so future
                // turns can prefix-match against the whole
                // history.  Newly-sampled tokens get appended
                // via GenerationStub as they're emitted.
                self.prev_tokens.borrow_mut().extend_from_slice(&suffix);

                // Build a sampler chain per generation call.
                // Greedy for options.temperature == None or 0;
                // temp + top-k + dist otherwise.
                let sampler = unsafe {
                    let params = llama_sampler_chain_default_params();
                    let chain = llama_sampler_chain_init(params);
                    if chain.is_null() {
                        return Err(GenerationError::EngineFailure(
                            "llama_sampler_chain_init returned null".into(),
                        ));
                    }
                    let temp = options.temperature.unwrap_or(0.0);
                    if temp <= 0.0 {
                        llama_sampler_chain_add(chain, llama_sampler_init_greedy());
                    } else {
                        let k = options.top_k.unwrap_or(40) as i32;
                        llama_sampler_chain_add(chain, llama_sampler_init_top_k(k));
                        llama_sampler_chain_add(chain, llama_sampler_init_temp(temp));
                        let seed = options.seed.unwrap_or(0xC0F1E) as u32;
                        llama_sampler_chain_add(chain, llama_sampler_init_dist(seed));
                    }
                    chain
                };

                let max_tokens = options.max_output_tokens.unwrap_or(256);

                // Rev 5 safety hardening — hand Generation a
                // strong Rc clone of the session's token history
                // instead of the earlier raw pointer.  Now
                // Session-drop-before-Generation-drop is safe:
                // the RefCell stays alive as long as EITHER
                // holds a strong reference.
                let session_history = std::rc::Rc::clone(&self.prev_tokens);

                let empty_suffix = suffix.is_empty();
                Ok(Generation::new(GenerationStub {
                    ctx: std::rc::Rc::clone(&self.ctx),
                    _model_keep_alive: std::rc::Rc::clone(&self._model_keep_alive),
                    vocab_raw: vocab,
                    sampler: core::cell::Cell::new(sampler),
                    prompt_tokens: core::cell::RefCell::new(suffix),
                    pending_token: core::cell::Cell::new(if empty_suffix { -1 } else { 0 }),
                    prompt_processed: core::cell::Cell::new(empty_suffix),
                    finished: core::cell::Cell::new(false),
                    tokens_emitted: core::cell::Cell::new(0),
                    max_tokens: core::cell::Cell::new(max_tokens),
                    eos_token: core::cell::Cell::new(eos),
                    session_history: Some(session_history),
                    stop_strings: options.stop.clone(),
                    accumulated_text: core::cell::RefCell::new(Vec::new()),
                }))
            }
            #[cfg(not(llama_linked))]
            {
                let _ = messages;
                let _ = options;
                Err(GenerationError::EngineFailure(
                    "Phase B stub — no libllama link".into(),
                ))
            }
        }

        fn reset(&self) {
            #[cfg(llama_linked)]
            {
                extern "C" {
                    fn llama_get_memory(
                        ctx: *const core::ffi::c_void,
                    ) -> *mut core::ffi::c_void;
                    fn llama_memory_clear(
                        mem: *mut core::ffi::c_void,
                        data: bool,
                    );
                }
                unsafe {
                    let mem = llama_get_memory(self.ctx.0);
                    if !mem.is_null() {
                        llama_memory_clear(mem, true);
                    }
                }
                // Rev 4 — reset the tracked token history so
                // the next generate() call decodes its full
                // prompt.
                self.prev_tokens.borrow_mut().clear();
            }
        }

        fn stats(&self) -> SessionStats {
            #[cfg(llama_linked)]
            {
                extern "C" {
                    fn llama_perf_context(
                        ctx: *const core::ffi::c_void,
                    ) -> LlamaPerfContextData;
                }
                let data = unsafe { llama_perf_context(self.ctx.0) };
                let ms_to_ns = |ms: f64| -> u64 {
                    let v = ms * 1_000_000.0;
                    if v.is_finite() && v >= 0.0 { v as u64 } else { 0 }
                };
                return SessionStats {
                    input_tokens: data.n_p_eval.max(0) as u64,
                    output_tokens: data.n_eval.max(0) as u64,
                    load_duration_ns: if data.t_load_ms > 0.0 {
                        Some(ms_to_ns(data.t_load_ms))
                    } else { None },
                    prefill_duration_ns: ms_to_ns(data.t_p_eval_ms),
                    decode_duration_ns: ms_to_ns(data.t_eval_ms),
                    first_token_duration_ns: None,
                    peak_memory: None,
                };
            }
            #[cfg(not(llama_linked))]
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
    }

    /// Real per-generation state.  `ctx_raw` + `vocab_raw` are
    /// borrowed from Session / EngineModel.  `sampler` is
    /// owned here and freed on Drop.  `session_history`
    /// (Rev 5 safety) is an `Rc` clone of the parent Session's
    /// `prev_tokens` — reference-counted so Generation.drop
    /// can outlive Session.drop without dangling.
    /// `accumulated_text` (Rev 5) is the running byte string
    /// of all emitted piece bytes so stop-sequence detection
    /// can check for multi-token stop strings.
    pub struct GenerationStub {
        // Rev 10 — Rc<LlamaContextPtr> + Rc<LlamaModelPtr>
        // (kept alive parallel to ctx) instead of raw ptr.
        // Keeps both alive across the resource-boundary
        // drops of Session and EngineModel (adapter drops
        // both explicitly after obtaining Generation).
        #[cfg(llama_linked)]
        pub ctx: std::rc::Rc<LlamaContextPtr>,
        #[cfg(llama_linked)]
        pub _model_keep_alive: std::rc::Rc<LlamaModelPtr>,
        #[cfg(llama_linked)]
        pub vocab_raw: *const core::ffi::c_void,
        #[cfg(llama_linked)]
        pub sampler: core::cell::Cell<*mut core::ffi::c_void>,
        #[cfg(llama_linked)]
        pub prompt_tokens: core::cell::RefCell<Vec<i32>>,
        #[cfg(llama_linked)]
        pub pending_token: core::cell::Cell<i32>,
        #[cfg(llama_linked)]
        pub prompt_processed: core::cell::Cell<bool>,
        pub finished: core::cell::Cell<bool>,
        #[cfg(llama_linked)]
        pub tokens_emitted: core::cell::Cell<u32>,
        #[cfg(llama_linked)]
        pub max_tokens: core::cell::Cell<u32>,
        #[cfg(llama_linked)]
        pub eos_token: core::cell::Cell<i32>,
        #[cfg(llama_linked)]
        pub session_history: Option<std::rc::Rc<core::cell::RefCell<Vec<i32>>>>,
        #[cfg(llama_linked)]
        pub stop_strings: Vec<String>,
        #[cfg(llama_linked)]
        pub accumulated_text: core::cell::RefCell<Vec<u8>>,
    }

    #[cfg(llama_linked)]
    impl Drop for GenerationStub {
        fn drop(&mut self) {
            extern "C" {
                fn llama_sampler_free(smpl: *mut core::ffi::c_void);
            }
            let s = self.sampler.get();
            if !s.is_null() {
                unsafe { llama_sampler_free(s); }
                self.sampler.set(core::ptr::null_mut());
            }
        }
    }

    impl GuestGeneration for GenerationStub {
        fn next(&self) -> Result<Option<GenerationEvent>, GenerationError> {
            if self.finished.get() {
                return Ok(None);
            }
            #[cfg(llama_linked)]
            {
                use bindings::exports::tegmentum
                    ::cognition_llm_engine::types::{FinishReason, TokenEvent};
                extern "C" {
                    fn llama_batch_get_one(
                        tokens: *mut i32,
                        n_tokens: i32,
                    ) -> LlamaBatch;
                    fn llama_decode(
                        ctx: *mut core::ffi::c_void,
                        batch: LlamaBatch,
                    ) -> i32;
                    fn llama_sampler_sample(
                        smpl: *mut core::ffi::c_void,
                        ctx: *mut core::ffi::c_void,
                        idx: i32,
                    ) -> i32;
                    fn llama_token_to_piece(
                        vocab: *const core::ffi::c_void,
                        token: i32,
                        buf: *mut core::ffi::c_char,
                        length: i32,
                        lstrip: i32,
                        special: bool,
                    ) -> i32;
                }

                let ctx = self.ctx.0 as *mut core::ffi::c_void;
                let sampler = self.sampler.get();
                if ctx.is_null() || sampler.is_null() {
                    return Err(GenerationError::EngineFailure(
                        "GenerationStub.next: ctx/sampler is null".into(),
                    ));
                }

                // Emit Finish when we hit max_tokens.
                if self.tokens_emitted.get() >= self.max_tokens.get() {
                    self.finished.set(true);
                    return Ok(Some(GenerationEvent::Finish(FinishReason::Length)));
                }

                // Step 1: on the first call, decode the prompt
                // (prefill) then sample the first token.
                // Subsequent calls decode the previously sampled
                // token then sample the next.
                let sampled: i32 = if !self.prompt_processed.get() {
                    let mut tokens = self.prompt_tokens.borrow_mut();
                    let n = tokens.len() as i32;
                    if n <= 0 {
                        self.finished.set(true);
                        return Ok(Some(GenerationEvent::Finish(FinishReason::Stop)));
                    }
                    // Rev 8 diagnostic — llama_decode rc<0 can
                    // fire on invalid batch (n_tokens=0, exceeds
                    // n_ctx, seq_id error).  Surface the token
                    // count in the error so the test client
                    // sees WHY rather than just rc=-1.
                    let batch = unsafe { llama_batch_get_one(tokens.as_mut_ptr(), n) };
                    let rc = unsafe { llama_decode(ctx, batch) };
                    if rc != 0 {
                        // Get the context's memory position to see
                        // if KV state exceeded n_ctx.
                        extern "C" {
                            fn llama_n_ctx(ctx: *const core::ffi::c_void) -> u32;
                        }
                        let n_ctx = unsafe { llama_n_ctx(ctx) };
                        return Err(GenerationError::EngineFailure(
                            format!(
                                "llama_decode(prompt) rc={rc}: n_tokens={n} \
                                 n_ctx={n_ctx} first_tok={:?}",
                                tokens.get(0).copied(),
                            ),
                        ));
                    }
                    self.prompt_processed.set(true);
                    // Sample from the last logits position.
                    unsafe { llama_sampler_sample(sampler, ctx, -1) }
                } else {
                    // Rev 4 — pending_token == -1 is the
                    // "prompt was an exact prefix of KV history"
                    // sentinel: no decode needed, sample from
                    // the position the last prev_token settled
                    // at (its logits are still current).
                    let mut tok = self.pending_token.get();
                    if tok >= 0 {
                        let batch = unsafe {
                            llama_batch_get_one(&mut tok as *mut i32, 1)
                        };
                        let rc = unsafe { llama_decode(ctx, batch) };
                        if rc != 0 {
                            return Err(GenerationError::EngineFailure(
                                format!("llama_decode(step) rc={rc}"),
                            ));
                        }
                    }
                    unsafe { llama_sampler_sample(sampler, ctx, -1) }
                };

                // Detect end-of-stream.
                if sampled == self.eos_token.get() {
                    self.finished.set(true);
                    return Ok(Some(GenerationEvent::Finish(FinishReason::Stop)));
                }

                // Detokenize this token.  128 bytes fits nearly
                // every real vocabulary piece; the resize-on-
                // shortfall dance handles the rare longer ones.
                let mut piece_buf: Vec<u8> = vec![0; 128];
                let plen = unsafe {
                    llama_token_to_piece(
                        self.vocab_raw,
                        sampled,
                        piece_buf.as_mut_ptr() as *mut core::ffi::c_char,
                        piece_buf.len() as i32,
                        0,       // lstrip
                        false,   // special
                    )
                };
                let piece_len = if plen < 0 {
                    piece_buf.resize((-plen) as usize, 0);
                    let n2 = unsafe {
                        llama_token_to_piece(
                            self.vocab_raw,
                            sampled,
                            piece_buf.as_mut_ptr() as *mut core::ffi::c_char,
                            piece_buf.len() as i32,
                            0,
                            false,
                        )
                    };
                    if n2 < 0 { 0 } else { n2 as usize }
                } else { plen as usize };
                piece_buf.truncate(piece_len);

                self.pending_token.set(sampled);
                self.tokens_emitted.set(self.tokens_emitted.get() + 1);

                // Rev 5 — record the sampled token via Rc
                // reference to the Session's history so the next
                // generate() call can prefix-match against the
                // growing KV cache.  Rc replaces the earlier
                // raw pointer; no unsafe needed.
                if let Some(hist) = &self.session_history {
                    hist.borrow_mut().push(sampled);
                }

                // Rev 5 — stop-sequence detection.  Append the
                // new piece bytes to the accumulated text and
                // check if any GenerationOptions.stop string
                // now appears.  A match sets finished=true so
                // the next call() emits Finish(Stop).
                if !self.stop_strings.is_empty() {
                    self.accumulated_text
                        .borrow_mut()
                        .extend_from_slice(&piece_buf);
                    let acc = self.accumulated_text.borrow();
                    let acc_str = core::str::from_utf8(&acc).unwrap_or("");
                    for stop in &self.stop_strings {
                        if !stop.is_empty() && acc_str.contains(stop.as_str()) {
                            self.finished.set(true);
                            break;
                        }
                    }
                }

                Ok(Some(GenerationEvent::Token(TokenEvent {
                    token: sampled as u32,
                    piece: piece_buf,
                })))
            }
            #[cfg(not(llama_linked))]
            {
                self.finished.set(true);
                Ok(Some(GenerationEvent::Finish(bindings::exports::tegmentum
                    ::cognition_llm_engine::types::FinishReason::Stop)))
            }
        }

        fn cancel(&self) {
            self.finished.set(true);
        }
    }

    // Wire the export macros for both the llm-engine interface
    // and the sibling types interface.  `with_types_in
    // bindings` tells wit-bindgen to find the resource
    // associated-types (Session / Generation / EngineModel) in
    // the generated bindings module.
    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
