// llama_wrapper.cpp — thin C++ wrappers over llama.cpp entry points
// whose C ABI passes complex structs by value.
//
// Compiled as C++ so we can `try`/`catch` C++ exceptions raised
// inside libllama (`std::out_of_range`, `std::runtime_error` from
// GGUF metadata parsing, tensor validation, etc.) and surface them
// to the Rust FFI caller as an error code plus a stderr message —
// otherwise a wasm-exception propagates out through the WIT export
// and traps the host.
//
// Linked into ggml-webgpu.wasm at wasi-sdk link time by
// scripts/spike-d1-full.sh.

#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <cmath>
#include <exception>
#include <limits>
#include <stdexcept>
#include <vector>
#include "llama.h"
#include "gguf.h"
#include "mtmd.h"

// Substrate-only GGUF probe — opens the file via WASI, parses the
// GGUF header (magic + KV pairs + tensor manifest), and reports the
// counts to stderr.  No llama.cpp architecture-specific metadata
// dispatch here, so it can't hit an out_of_range in libllama's
// LLM_KV / LLM_ARCH map lookups.  This is the true "substrate
// works" evidence — before llama.cpp's model-loader adds its own
// requirements on top.
extern "C" int32_t cognition_gguf_smoke_open(const char * path) {
    std::fprintf(stderr, "cognition_gguf_smoke_open: opening %s\n", path);

    struct gguf_init_params gp;
    gp.no_alloc = true;
    gp.ctx      = nullptr;

    struct gguf_context * gctx = nullptr;
    try {
        gctx = gguf_init_from_file(path, gp);
    } catch (const std::exception & e) {
        std::fprintf(stderr,
                     "cognition_gguf_smoke_open: caught std::exception: %s\n",
                     e.what());
        return 2;
    } catch (...) {
        return 3;
    }

    if (gctx == nullptr) {
        std::fprintf(stderr,
                     "cognition_gguf_smoke_open: gguf_init_from_file returned NULL\n");
        return 1;
    }

    int64_t n_kv      = gguf_get_n_kv(gctx);
    int64_t n_tensors = gguf_get_n_tensors(gctx);
    std::fprintf(stderr,
                 "cognition_gguf_smoke_open: GGUF parsed OK — n_kv=%lld n_tensors=%lld\n",
                 (long long) n_kv, (long long) n_tensors);

    gguf_free(gctx);
    return 0;
}

extern "C" int32_t cognition_llama_smoke_load(const char * path) {
    std::fprintf(stderr, "cognition_llama_smoke_load: opening %s\n", path);

    struct llama_model_params mparams = llama_model_default_params();
    mparams.vocab_only    = false;  // load real tensors (weights + biases)
    mparams.n_gpu_layers  = 0;      // CPU-only for the load smoke
    mparams.check_tensors = false;
    mparams.progress_callback = nullptr;
    mparams.progress_callback_user_data = nullptr;

    struct llama_model * model = nullptr;
    try {
        model = llama_model_load_from_file(path, mparams);
    } catch (const std::exception & e) {
        std::fprintf(stderr,
                     "cognition_llama_smoke_load: caught std::exception: %s\n",
                     e.what());
        return 2;
    } catch (...) {
        std::fprintf(stderr,
                     "cognition_llama_smoke_load: caught unknown exception\n");
        return 3;
    }

    if (model == nullptr) {
        std::fprintf(stderr,
                     "cognition_llama_smoke_load: llama_model_load_from_file returned NULL\n");
        return 1;
    }

    try {
        int32_t n_ctx_train = llama_model_n_ctx_train(model);
        int32_t n_embd      = llama_model_n_embd(model);
        int32_t n_layer     = llama_model_n_layer(model);
        int32_t n_head      = llama_model_n_head(model);
        uint64_t n_params   = llama_model_n_params(model);
        uint64_t size_bytes = llama_model_size(model);

        const struct llama_vocab * vocab = llama_model_get_vocab(model);
        int32_t n_vocab = (vocab != nullptr) ? llama_vocab_n_tokens(vocab) : -1;

        std::fprintf(stderr,
                     "cognition_llama_smoke_load: loaded OK — "
                     "n_params=%llu size=%llu n_ctx_train=%d n_embd=%d "
                     "n_layer=%d n_head=%d n_vocab=%d\n",
                     (unsigned long long) n_params,
                     (unsigned long long) size_bytes,
                     n_ctx_train, n_embd, n_layer, n_head, n_vocab);

        char desc[256];
        int32_t desc_len = llama_model_desc(model, desc, sizeof(desc));
        if (desc_len > 0) {
            std::fprintf(stderr, "cognition_llama_smoke_load: desc = %s\n", desc);
        }
    } catch (const std::exception & e) {
        std::fprintf(stderr,
                     "cognition_llama_smoke_load: metadata query threw: %s\n",
                     e.what());
        llama_model_free(model);
        return 4;
    }

    llama_model_free(model);
    return 0;
}

// Real generate: load model, tokenize prompt, greedy-decode
// `max_tokens` tokens, detokenize each, and append to `out_buf`.
// Returns bytes actually written (>=0), or a negative error code.
// Model is freed on every call — good enough for a smoke; a
// stateful entry point can be layered on top later.
extern "C" int32_t cognition_llama_generate(
    const char * path,
    const char * prompt,
    int32_t max_tokens,
    char * out_buf,
    int32_t out_buf_len
) {
    if (path == nullptr || prompt == nullptr || out_buf == nullptr ||
        out_buf_len <= 0 || max_tokens <= 0) {
        return -1;
    }

    std::fprintf(stderr,
                 "cognition_llama_generate: model=%s max=%d prompt=%s\n",
                 path, max_tokens, prompt);

    // ── Load model with real tensors (no vocab_only). ──
    struct llama_model_params mparams = llama_model_default_params();
    mparams.vocab_only    = false;
    // Route every transformer layer to the WebGPU backend that
    // `cognition:webgpu-shim/backend#register` installed at boot.
    // ggml walks the backend registry looking for a GPU device;
    // with the WebGPU backend registered + no other GPU backend
    // linked in, it picks WebGPU.  Falls back to CPU per-layer if
    // the WebGPU backend refuses a specific op (see ggml-webgpu
    // op-coverage log at load time).
    mparams.n_gpu_layers  = 99;
    mparams.check_tensors = false;
    mparams.progress_callback = nullptr;

    struct llama_model * model = nullptr;
    try {
        model = llama_model_load_from_file(path, mparams);
    } catch (const std::exception & e) {
        std::fprintf(stderr, "generate: model load threw: %s\n", e.what());
        return -2;
    }
    if (model == nullptr) {
        std::fprintf(stderr, "generate: model load returned NULL\n");
        return -2;
    }

    const struct llama_vocab * vocab = llama_model_get_vocab(model);
    if (vocab == nullptr) {
        std::fprintf(stderr, "generate: vocab NULL\n");
        llama_model_free(model);
        return -3;
    }

    // ── Context ──
    // Use libllama's defaults for `offload_kqv` + `op_offload`
    // (both true post-2024) so KV cache + per-op dispatch reach
    // the WebGPU backend selected above.  Flash-attention stays
    // disabled — `resolve_fused_ops` traps under wasi-sdk 33.
    struct llama_context_params cparams = llama_context_default_params();
    cparams.n_ctx           = 512;
    cparams.n_batch         = 128;
    cparams.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_DISABLED;
    struct llama_context * ctx = llama_init_from_model(model, cparams);
    if (ctx == nullptr) {
        std::fprintf(stderr, "generate: context init failed\n");
        llama_model_free(model);
        return -4;
    }

    // ── Tokenize prompt. ──
    int32_t prompt_len = 0;
    while (prompt[prompt_len] != '\0' && prompt_len < 4096) prompt_len++;
    std::vector<llama_token> tokens(prompt_len + 8);
    int32_t n_tok = llama_tokenize(
        vocab, prompt, prompt_len,
        tokens.data(), (int32_t) tokens.size(),
        /*add_special=*/true, /*parse_special=*/false);
    if (n_tok < 0) {
        // Buffer too small — resize.
        tokens.resize(-n_tok);
        n_tok = llama_tokenize(
            vocab, prompt, prompt_len,
            tokens.data(), (int32_t) tokens.size(),
            true, false);
    }
    if (n_tok <= 0) {
        std::fprintf(stderr, "generate: tokenize failed (rc=%d)\n", n_tok);
        llama_free(ctx);
        llama_model_free(model);
        return -5;
    }
    tokens.resize(n_tok);
    std::fprintf(stderr, "generate: prompt tokenized to %d tokens\n", n_tok);

    // ── Decode prompt. ──
    llama_batch batch = llama_batch_get_one(tokens.data(), n_tok);
    if (llama_decode(ctx, batch) != 0) {
        std::fprintf(stderr, "generate: prompt-decode failed\n");
        llama_free(ctx);
        llama_model_free(model);
        return -6;
    }

    // ── Greedy generate loop. ──
    int32_t n_vocab = llama_vocab_n_tokens(vocab);
    int32_t out_pos = 0;
    for (int32_t step = 0; step < max_tokens; step++) {
        float * logits = llama_get_logits(ctx);
        if (logits == nullptr) {
            std::fprintf(stderr, "generate: get_logits NULL @ step %d\n", step);
            break;
        }
        // Argmax.
        llama_token next = 0;
        float best = logits[0];
        for (int32_t i = 1; i < n_vocab; i++) {
            if (logits[i] > best) { best = logits[i]; next = i; }
        }
        // EOG?  Stop.
        if (llama_vocab_is_eog(vocab, next)) {
            std::fprintf(stderr, "generate: EOG token %d @ step %d\n", next, step);
            break;
        }
        // Detokenize to a piece.
        char piece[256];
        int32_t piece_len = llama_token_to_piece(
            vocab, next, piece, (int32_t) sizeof(piece),
            /*lstrip=*/0, /*special=*/false);
        if (piece_len < 0) {
            std::fprintf(stderr, "generate: token_to_piece rc=%d\n", piece_len);
            break;
        }
        // Append to out_buf if room.
        if (out_pos + piece_len > out_buf_len) {
            std::fprintf(stderr, "generate: out_buf full @ step %d\n", step);
            break;
        }
        for (int32_t i = 0; i < piece_len; i++) {
            out_buf[out_pos++] = piece[i];
        }
        // Feed next token back through decode.
        llama_batch next_batch = llama_batch_get_one(&next, 1);
        if (llama_decode(ctx, next_batch) != 0) {
            std::fprintf(stderr, "generate: decode failed @ step %d\n", step);
            break;
        }
    }

    std::fprintf(stderr, "generate: wrote %d bytes\n", out_pos);

    llama_free(ctx);
    llama_model_free(model);
    return out_pos;
}

// ────────────────────────────────────────────────────────────────
// Streaming generate — split generate into start / poll so callers
// can receive tokens as they're produced instead of waiting for the
// whole loop to finish.  Only one session may be live at a time
// (the substrate is single-threaded and the shim is single-instance
// per composed wasm).
//
// State is module-static; a second `start` cancels a live session
// via `session_cleanup()`.

namespace {

struct StreamSession {
    llama_model *              model      = nullptr;
    llama_context *            ctx        = nullptr;
    const llama_vocab *        vocab      = nullptr;
    int32_t                    max_tokens = 0;
    int32_t                    step       = 0;
    int32_t                    n_vocab    = 0;
    bool                       done       = true;
};

static StreamSession g_stream;

static void session_cleanup(StreamSession & s) {
    if (s.ctx) {
        llama_free(s.ctx);
        s.ctx = nullptr;
    }
    if (s.model) {
        llama_model_free(s.model);
        s.model = nullptr;
    }
    s.vocab      = nullptr;
    s.max_tokens = 0;
    s.step       = 0;
    s.n_vocab    = 0;
    s.done       = true;
}

}  // namespace

// Returns 1 on success, 0 on failure.  On failure the session is
// left cleaned up and `_poll` returns end-of-stream immediately.
extern "C" int32_t cognition_llama_generate_start(
    const char * path,
    const char * prompt,
    int32_t max_tokens
) {
    session_cleanup(g_stream);

    if (path == nullptr || prompt == nullptr || max_tokens <= 0) {
        std::fprintf(stderr, "generate_start: invalid args\n");
        return 0;
    }

    std::fprintf(stderr,
                 "generate_start: model=%s max=%d prompt=%s\n",
                 path, max_tokens, prompt);

    struct llama_model_params mparams = llama_model_default_params();
    mparams.vocab_only    = false;
    // See run-llm-generate above for the WebGPU offload rationale;
    // same policy applies to the streaming session.
    mparams.n_gpu_layers  = 99;
    mparams.check_tensors = false;
    mparams.progress_callback = nullptr;

    struct llama_model * model = nullptr;
    try {
        model = llama_model_load_from_file(path, mparams);
    } catch (const std::exception & e) {
        std::fprintf(stderr, "generate_start: model load threw: %s\n", e.what());
        return 0;
    }
    if (model == nullptr) {
        std::fprintf(stderr, "generate_start: model load returned NULL\n");
        return 0;
    }

    const struct llama_vocab * vocab = llama_model_get_vocab(model);
    if (vocab == nullptr) {
        std::fprintf(stderr, "generate_start: vocab NULL\n");
        llama_model_free(model);
        return 0;
    }

    struct llama_context_params cparams = llama_context_default_params();
    cparams.n_ctx           = 512;
    cparams.n_batch         = 128;
    cparams.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_DISABLED;
    struct llama_context * ctx = llama_init_from_model(model, cparams);
    if (ctx == nullptr) {
        std::fprintf(stderr, "generate_start: context init failed\n");
        llama_model_free(model);
        return 0;
    }

    int32_t prompt_len = 0;
    while (prompt[prompt_len] != '\0' && prompt_len < 4096) prompt_len++;
    std::vector<llama_token> tokens(prompt_len + 8);
    int32_t n_tok = llama_tokenize(
        vocab, prompt, prompt_len,
        tokens.data(), (int32_t) tokens.size(),
        /*add_special=*/true, /*parse_special=*/false);
    if (n_tok < 0) {
        tokens.resize(-n_tok);
        n_tok = llama_tokenize(
            vocab, prompt, prompt_len,
            tokens.data(), (int32_t) tokens.size(),
            true, false);
    }
    if (n_tok <= 0) {
        std::fprintf(stderr, "generate_start: tokenize failed (rc=%d)\n", n_tok);
        llama_free(ctx);
        llama_model_free(model);
        return 0;
    }
    tokens.resize(n_tok);
    std::fprintf(stderr, "generate_start: prompt tokenized to %d tokens\n", n_tok);

    llama_batch batch = llama_batch_get_one(tokens.data(), n_tok);
    if (llama_decode(ctx, batch) != 0) {
        std::fprintf(stderr, "generate_start: prompt-decode failed\n");
        llama_free(ctx);
        llama_model_free(model);
        return 0;
    }

    g_stream.model      = model;
    g_stream.ctx        = ctx;
    g_stream.vocab      = vocab;
    g_stream.max_tokens = max_tokens;
    g_stream.step       = 0;
    g_stream.n_vocab    = llama_vocab_n_tokens(vocab);
    g_stream.done       = false;
    return 1;
}

// Advances the active session by one token.  Returns number of
// bytes written to `out_buf` (>= 0) — a value of 0 with `*done_out`
// set means the session finished (max_tokens reached, EOG, or
// decode failure).  Returns -1 with `*done_out` set on the "no
// active session" case.
//
// The caller reads (byte_count, done) as a pair per poll.
extern "C" int32_t cognition_llama_generate_poll(
    char *     out_buf,
    int32_t    out_buf_len,
    int32_t *  done_out
) {
    if (done_out != nullptr) *done_out = 0;

    if (g_stream.done || g_stream.ctx == nullptr) {
        if (done_out != nullptr) *done_out = 1;
        return -1;
    }
    if (out_buf == nullptr || out_buf_len <= 0) {
        if (done_out != nullptr) *done_out = 1;
        session_cleanup(g_stream);
        return -1;
    }

    if (g_stream.step >= g_stream.max_tokens) {
        if (done_out != nullptr) *done_out = 1;
        session_cleanup(g_stream);
        return 0;
    }

    float * logits = llama_get_logits(g_stream.ctx);
    if (logits == nullptr) {
        std::fprintf(stderr, "generate_poll: get_logits NULL @ step %d\n", g_stream.step);
        if (done_out != nullptr) *done_out = 1;
        session_cleanup(g_stream);
        return 0;
    }
    llama_token next = 0;
    float best = logits[0];
    for (int32_t i = 1; i < g_stream.n_vocab; i++) {
        if (logits[i] > best) { best = logits[i]; next = i; }
    }
    if (llama_vocab_is_eog(g_stream.vocab, next)) {
        std::fprintf(stderr, "generate_poll: EOG token %d @ step %d\n", next, g_stream.step);
        if (done_out != nullptr) *done_out = 1;
        session_cleanup(g_stream);
        return 0;
    }

    char piece[256];
    int32_t piece_len = llama_token_to_piece(
        g_stream.vocab, next, piece, (int32_t) sizeof(piece),
        /*lstrip=*/0, /*special=*/false);
    if (piece_len < 0) {
        std::fprintf(stderr, "generate_poll: token_to_piece rc=%d\n", piece_len);
        if (done_out != nullptr) *done_out = 1;
        session_cleanup(g_stream);
        return 0;
    }
    int32_t take = piece_len;
    if (take > out_buf_len) take = out_buf_len;
    for (int32_t i = 0; i < take; i++) out_buf[i] = piece[i];

    // Feed next token forward for the following poll.
    llama_batch next_batch = llama_batch_get_one(&next, 1);
    if (llama_decode(g_stream.ctx, next_batch) != 0) {
        std::fprintf(stderr, "generate_poll: decode failed @ step %d\n", g_stream.step);
        // Return the piece we already produced; next poll flags done.
        g_stream.done = true;
    }

    g_stream.step += 1;
    return take;
}

// Cancel the active streaming session (if any).  Idempotent —
// safe to call when no session is live.
extern "C" void cognition_llama_generate_cancel() {
    session_cleanup(g_stream);
}

// ────────────────────────────────────────────────────────────────
// VLM (image → text) — Phase B.1: smoke.
//
// Returns libmtmd's default media-marker string ("<__media__>").
// A non-empty return proves libmtmd links + exports work under
// the wasi-sdk shim path.  The real generate-start with model
// load + tokenize + decode lands in Phase B.2.

extern "C" int32_t cognition_vlm_smoke(char * out_buf, int32_t out_buf_len) {
    if (out_buf == nullptr || out_buf_len <= 0) return -1;
    const char * marker = mtmd_default_marker();
    if (marker == nullptr) return -1;
    int32_t n = 0;
    while (marker[n] != '\0' && n < out_buf_len) {
        out_buf[n] = marker[n];
        n++;
    }
    return n;
}

// ────────────────────────────────────────────────────────────────
// VLM streaming generate (Phase B.2).
//
// Loads text.gguf + mmproj.gguf via mtmd, tokenizes a prompt +
// one image, feeds text-chunks through llama_decode and
// image-chunks through mtmd_encode_chunk → llama_decode(embd
// batch), then leaves the shared `g_stream` primed for
// `cognition_llama_generate_poll` / `cognition_llama_generate
// _cancel` to walk the sample loop.
//
// Only one active session at a time — same convention as the
// text-only path.
//
// Returns 1 on success, 0 on failure (stderr describes).

extern "C" int32_t cognition_vlm_generate_start(
    const char *          text_gguf_path,
    const char *          mmproj_gguf_path,
    const char *          prompt,
    const unsigned char * image_rgb,
    int32_t               image_w,
    int32_t               image_h,
    int32_t               max_tokens
) {
    session_cleanup(g_stream);

    if (text_gguf_path == nullptr || mmproj_gguf_path == nullptr
        || prompt == nullptr || image_rgb == nullptr
        || image_w <= 0 || image_h <= 0 || max_tokens <= 0) {
        std::fprintf(stderr, "vlm_generate_start: invalid args\n");
        return 0;
    }

    std::fprintf(stderr,
                 "vlm_generate_start: text=%s mmproj=%s w=%d h=%d max=%d prompt=%s\n",
                 text_gguf_path, mmproj_gguf_path, image_w, image_h,
                 max_tokens, prompt);

    // 1. Text model load (same policy as text-only lane —
    //    n_gpu_layers=99, defaults for offload_kqv + op_offload).
    struct llama_model_params mparams = llama_model_default_params();
    mparams.vocab_only    = false;
    mparams.n_gpu_layers  = 99;
    mparams.check_tensors = false;
    mparams.progress_callback = nullptr;

    struct llama_model * model = nullptr;
    try {
        model = llama_model_load_from_file(text_gguf_path, mparams);
    } catch (const std::exception & e) {
        std::fprintf(stderr, "vlm_generate_start: text-model load threw: %s\n", e.what());
        return 0;
    }
    if (model == nullptr) {
        std::fprintf(stderr, "vlm_generate_start: text-model load returned NULL\n");
        return 0;
    }

    const struct llama_vocab * vocab = llama_model_get_vocab(model);
    if (vocab == nullptr) {
        std::fprintf(stderr, "vlm_generate_start: vocab NULL\n");
        llama_model_free(model);
        return 0;
    }

    // 2. Llama context — same shape as the text-only lane; the
    //    VLM path adds one image chunk (usually 64-256 tokens)
    //    plus a short prompt on top, well under 512.
    struct llama_context_params cparams = llama_context_default_params();
    cparams.n_ctx           = 512;
    cparams.n_batch         = 128;
    cparams.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_DISABLED;
    struct llama_context * ctx = llama_init_from_model(model, cparams);
    if (ctx == nullptr) {
        std::fprintf(stderr, "vlm_generate_start: llama_init_from_model failed\n");
        llama_model_free(model);
        return 0;
    }

    // 3. Init mtmd from mmproj.gguf + the text model.
    struct mtmd_context_params mtparams = mtmd_context_params_default();
    // Run the CLIP encoder on the CPU backend: ggml-webgpu doesn't
    // implement every op the SigLIP-shaped vision graph needs
    // (Conv2D, LayerNorm, GELU variants), and a hot dispatch to an
    // unimplemented op traps with `unreachable` deep in the shim.
    // Text model still runs on WebGPU via llama_context's own
    // backend selection.
    mtparams.use_gpu       = false;
    mtparams.print_timings = false;
    mtparams.n_threads     = 1;
    mtparams.media_marker  = mtmd_default_marker();
    mtparams.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_DISABLED;
    // Warmup would trigger the same pipeline compile as the first
    // real encode — skip it so first-image latency is paid once
    // rather than twice.
    mtparams.warmup = false;
    mtmd_context * mctx = nullptr;
    try {
        mctx = mtmd_init_from_file(mmproj_gguf_path, model, mtparams);
    } catch (const std::exception & e) {
        std::fprintf(stderr, "vlm_generate_start: mtmd_init_from_file threw: %s\n", e.what());
        llama_free(ctx);
        llama_model_free(model);
        return 0;
    }
    if (mctx == nullptr) {
        std::fprintf(stderr, "vlm_generate_start: mtmd_init_from_file returned NULL\n");
        llama_free(ctx);
        llama_model_free(model);
        return 0;
    }

    std::fprintf(stderr, "vlm_generate_start: mtmd context created\n");

    // 4. Build the bitmap from RGB bytes (mtmd owns the copy).
    mtmd_bitmap * bmp = mtmd_bitmap_init(
        (uint32_t) image_w, (uint32_t) image_h, image_rgb);
    std::fprintf(stderr, "vlm_generate_start: bitmap init %s\n",
                 bmp ? "OK" : "NULL");
    if (bmp == nullptr) {
        std::fprintf(stderr, "vlm_generate_start: mtmd_bitmap_init returned NULL\n");
        mtmd_free(mctx);
        llama_free(ctx);
        llama_model_free(model);
        return 0;
    }

    // 5. Tokenize prompt + image → chunks.
    mtmd_input_text text = {};
    text.text          = prompt;
    text.text_len      = std::strlen(prompt);
    text.add_special   = true;
    text.parse_special = true;
    mtmd_input_chunks * chunks = mtmd_input_chunks_init();
    const mtmd_bitmap * bmp_ptrs[1] = { bmp };
    std::fprintf(stderr, "vlm_generate_start: about to tokenize\n");
    int tok_rc = mtmd_tokenize(mctx, chunks, &text, bmp_ptrs, 1);
    std::fprintf(stderr, "vlm_generate_start: tokenize rc=%d\n", tok_rc);
    if (tok_rc != 0) {
        std::fprintf(stderr, "vlm_generate_start: mtmd_tokenize rc=%d\n", tok_rc);
        mtmd_input_chunks_free(chunks);
        mtmd_bitmap_free(bmp);
        mtmd_free(mctx);
        llama_free(ctx);
        llama_model_free(model);
        return 0;
    }

    // 6. Iterate chunks: text → llama_decode(tokens); image →
    //    mtmd_encode_chunk + llama_decode(embd batch).
    int n_mmproj_embd = llama_model_n_embd_inp(model);
    llama_pos n_past = 0;
    size_t n_chunks = mtmd_input_chunks_size(chunks);
    std::fprintf(stderr, "vlm_generate_start: %zu chunks, n_embd=%d\n",
                 n_chunks, n_mmproj_embd);

    for (size_t i = 0; i < n_chunks; i++) {
        const mtmd_input_chunk * chunk = mtmd_input_chunks_get(chunks, i);
        mtmd_input_chunk_type ctype = mtmd_input_chunk_get_type(chunk);

        if (ctype == MTMD_INPUT_CHUNK_TYPE_TEXT) {
            size_t n_tok = 0;
            const llama_token * tokens_c =
                mtmd_input_chunk_get_tokens_text(chunk, &n_tok);
            if (tokens_c == nullptr || n_tok == 0) continue;
            // llama_batch_get_one takes non-const; copy through a
            // mutable buffer.
            std::vector<llama_token> toks(tokens_c, tokens_c + n_tok);
            llama_batch batch = llama_batch_get_one(toks.data(), (int32_t) n_tok);
            if (llama_decode(ctx, batch) != 0) {
                std::fprintf(stderr, "vlm_generate_start: text-chunk decode failed @ %zu\n", i);
                goto fail;
            }
            n_past += (llama_pos) n_tok;
        } else if (ctype == MTMD_INPUT_CHUNK_TYPE_IMAGE) {
            int enc_rc = mtmd_encode_chunk(mctx, chunk);
            if (enc_rc != 0) {
                std::fprintf(stderr, "vlm_generate_start: mtmd_encode_chunk rc=%d @ %zu\n",
                             enc_rc, i);
                goto fail;
            }
            float * embd = mtmd_get_output_embd(mctx);
            if (embd == nullptr) {
                std::fprintf(stderr, "vlm_generate_start: mtmd_get_output_embd NULL @ %zu\n", i);
                goto fail;
            }
            size_t n_img_tok = mtmd_input_chunk_get_n_tokens(chunk);
            std::fprintf(stderr, "vlm_generate_start: image chunk %zu → %zu tokens\n",
                         i, n_img_tok);

            // Build an embedding batch: batch.embd = <copied floats>,
            // batch.pos[i] = n_past + i, seq_id[i] = [0],
            // logits[last] = 1.
            llama_batch batch = llama_batch_init(
                (int32_t) n_img_tok, n_mmproj_embd, /*n_seq_max*/ 1);
            std::memcpy(batch.embd, embd,
                        n_img_tok * n_mmproj_embd * sizeof(float));
            batch.n_tokens = (int32_t) n_img_tok;
            for (size_t j = 0; j < n_img_tok; j++) {
                batch.pos[j]      = n_past + (llama_pos) j;
                batch.n_seq_id[j] = 1;
                batch.seq_id[j][0] = 0;
                batch.logits[j]   = (j == n_img_tok - 1) ? 1 : 0;
            }
            int dec_rc = llama_decode(ctx, batch);
            llama_batch_free(batch);
            if (dec_rc != 0) {
                std::fprintf(stderr, "vlm_generate_start: image-chunk decode rc=%d @ %zu\n",
                             dec_rc, i);
                goto fail;
            }
            n_past += (llama_pos) n_img_tok;
        } else {
            std::fprintf(stderr, "vlm_generate_start: unsupported chunk type %d @ %zu — skipping\n",
                         (int) ctype, i);
        }
    }

    // 7. Hand the primed session to `g_stream` so the existing
    //    poll/cancel loop drives the greedy-decode text output.
    g_stream.model      = model;
    g_stream.ctx        = ctx;
    g_stream.vocab      = vocab;
    g_stream.max_tokens = max_tokens;
    g_stream.step       = 0;
    g_stream.n_vocab    = llama_vocab_n_tokens(vocab);
    g_stream.done       = false;

    // 8. mtmd context, chunks, and bitmap are no longer needed —
    //    all image embeddings are already inside `ctx`'s KV
    //    cache.  Free them; keep model + ctx alive on g_stream.
    mtmd_input_chunks_free(chunks);
    mtmd_bitmap_free(bmp);
    mtmd_free(mctx);
    return 1;

fail:
    mtmd_input_chunks_free(chunks);
    mtmd_bitmap_free(bmp);
    mtmd_free(mctx);
    llama_free(ctx);
    llama_model_free(model);
    return 0;
}

// ────────────────────────────────────────────────────────────────
// Candidate-logprob scoring — the primitive Cognition Decision
// Models' candidate-logits strategy (§8) calls per candidate id.
//
// Loads the model once (cached), tokenizes `prompt` (with BOS) +
// `candidate` (without BOS), decodes the concatenation with logits
// enabled at every position, then sums per-token log-softmax'd
// logprobs for each candidate token position.  Returns
// ln P(candidate | prompt).
//
// Mirrors `cognition_ggml_adapter::llama_cpp::run_candidate_logprob`
// (the native lane) — same algorithm; the substrate difference is
// libllama + WebGPU backend live in this wasm rather than in the
// native process.
//
// Non-finite return values (NaN, ±inf) signal a failure whose
// message is printed to stderr.
// ────────────────────────────────────────────────────────────────

// Cached model + context across candidate calls.  Cognition Decision
// runs N candidates against one prompt; loading the model once and
// building a fresh context per call amortizes the load cost.
static struct llama_model *   g_score_model = nullptr;

static double stable_log_softmax_at(
    const float * logits, int32_t vocab_size, int32_t token_id
) {
    if (token_id < 0 || token_id >= vocab_size) return -std::numeric_limits<double>::infinity();
    // Two-pass stable log-softmax: subtract max, exp, sum, log.
    float max = logits[0];
    for (int32_t i = 1; i < vocab_size; i++) {
        if (logits[i] > max) max = logits[i];
    }
    if (!std::isfinite(max)) return std::numeric_limits<double>::quiet_NaN();
    double sum_exp = 0.0;
    for (int32_t i = 0; i < vocab_size; i++) {
        sum_exp += std::exp((double)(logits[i] - max));
    }
    double raw = (double) logits[token_id];
    // ln P(tok) = (raw - max) - ln(sum_exp)
    return (raw - (double) max) - std::log(sum_exp);
}

extern "C" double cognition_llama_candidate_logprob(
    const char * prompt,
    const char * candidate
) {
    if (prompt == nullptr || candidate == nullptr) {
        std::fprintf(stderr, "candidate_logprob: null arg\n");
        return std::numeric_limits<double>::quiet_NaN();
    }

    // Empty candidate — P("") = 1, ln 1 = 0.
    if (candidate[0] == '\0') return 0.0;

    // Lazy-load the model on first call.  Same convention as
    // decision-composed-host: read from /models/llm/model.gguf.
    if (g_score_model == nullptr) {
        struct llama_model_params mparams = llama_model_default_params();
        mparams.vocab_only    = false;
        mparams.n_gpu_layers  = 99;
        mparams.check_tensors = false;
        mparams.progress_callback = nullptr;
        const char * path = "/models/llm/model.gguf";
        try {
            g_score_model = llama_model_load_from_file(path, mparams);
        } catch (const std::exception & e) {
            std::fprintf(stderr, "candidate_logprob: load threw: %s\n", e.what());
            return std::numeric_limits<double>::quiet_NaN();
        }
        if (g_score_model == nullptr) {
            std::fprintf(stderr, "candidate_logprob: load returned NULL\n");
            return std::numeric_limits<double>::quiet_NaN();
        }
    }

    const struct llama_vocab * vocab = llama_model_get_vocab(g_score_model);
    if (vocab == nullptr) {
        std::fprintf(stderr, "candidate_logprob: vocab NULL\n");
        return std::numeric_limits<double>::quiet_NaN();
    }
    int32_t n_vocab = llama_vocab_n_tokens(vocab);

    // Tokenize prompt with BOS.
    int32_t prompt_len = 0;
    while (prompt[prompt_len] != '\0' && prompt_len < 8192) prompt_len++;
    std::vector<llama_token> ptok(prompt_len + 8);
    int32_t n_ptok = llama_tokenize(
        vocab, prompt, prompt_len,
        ptok.data(), (int32_t) ptok.size(),
        /*add_special=*/true, /*parse_special=*/false);
    if (n_ptok < 0) {
        ptok.resize(-n_ptok);
        n_ptok = llama_tokenize(vocab, prompt, prompt_len, ptok.data(), (int32_t) ptok.size(), true, false);
    }
    if (n_ptok <= 0) {
        std::fprintf(stderr, "candidate_logprob: prompt tokenize rc=%d\n", n_ptok);
        return std::numeric_limits<double>::quiet_NaN();
    }
    ptok.resize(n_ptok);

    // Tokenize candidate WITHOUT BOS.
    int32_t cand_len = 0;
    while (candidate[cand_len] != '\0' && cand_len < 8192) cand_len++;
    std::vector<llama_token> ctok(cand_len + 8);
    int32_t n_ctok = llama_tokenize(
        vocab, candidate, cand_len,
        ctok.data(), (int32_t) ctok.size(),
        /*add_special=*/false, /*parse_special=*/false);
    if (n_ctok < 0) {
        ctok.resize(-n_ctok);
        n_ctok = llama_tokenize(vocab, candidate, cand_len, ctok.data(), (int32_t) ctok.size(), false, false);
    }
    if (n_ctok <= 0) {
        std::fprintf(stderr, "candidate_logprob: candidate tokenize rc=%d\n", n_ctok);
        return 0.0;  // empty tokenized candidate → same as empty string
    }
    ctok.resize(n_ctok);

    int32_t total = n_ptok + n_ctok;

    // Fresh per-call context so the KV cache stays candidate-local.
    struct llama_context_params cparams = llama_context_default_params();
    cparams.n_ctx           = (uint32_t)(total + 8);
    cparams.n_batch         = (uint32_t) total;
    cparams.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_DISABLED;
    struct llama_context * ctx = llama_init_from_model(g_score_model, cparams);
    if (ctx == nullptr) {
        std::fprintf(stderr, "candidate_logprob: context init failed\n");
        return std::numeric_limits<double>::quiet_NaN();
    }

    // Stack prompt + candidate. Build the batch by hand so we can
    // request logits at EVERY position — llama_batch_get_one only
    // emits the last-token logit (batch.logits stays null), which
    // makes llama_get_logits_ith return null for interior positions.
    llama_batch batch = llama_batch_init(total, /*embd=*/0, /*n_seq_max=*/1);
    for (int32_t i = 0; i < n_ptok; i++) {
        batch.token   [batch.n_tokens] = ptok[i];
        batch.pos     [batch.n_tokens] = i;
        batch.n_seq_id[batch.n_tokens] = 1;
        batch.seq_id  [batch.n_tokens][0] = 0;
        batch.logits  [batch.n_tokens] = 1;
        batch.n_tokens++;
    }
    for (int32_t k = 0; k < n_ctok; k++) {
        batch.token   [batch.n_tokens] = ctok[k];
        batch.pos     [batch.n_tokens] = n_ptok + k;
        batch.n_seq_id[batch.n_tokens] = 1;
        batch.seq_id  [batch.n_tokens][0] = 0;
        batch.logits  [batch.n_tokens] = 1;
        batch.n_tokens++;
    }
    if (llama_decode(ctx, batch) != 0) {
        std::fprintf(stderr, "candidate_logprob: decode failed\n");
        llama_batch_free(batch);
        llama_free(ctx);
        return std::numeric_limits<double>::quiet_NaN();
    }

    // Sum per-position log-probs of each candidate token.
    // Position (n_ptok + k - 1) predicts candidate token k.
    double total_lp = 0.0;
    for (int32_t k = 0; k < n_ctok; k++) {
        int32_t pos = n_ptok + k - 1;
        float * logits = llama_get_logits_ith(ctx, pos);
        if (logits == nullptr) {
            std::fprintf(stderr, "candidate_logprob: get_logits_ith(%d) NULL\n", pos);
            llama_batch_free(batch);
            llama_free(ctx);
            return std::numeric_limits<double>::quiet_NaN();
        }
        double lp = stable_log_softmax_at(logits, n_vocab, (int32_t) ctok[k]);
        if (!std::isfinite(lp)) {
            std::fprintf(stderr, "candidate_logprob: non-finite lp at pos %d tok %d\n",
                         pos, (int32_t) ctok[k]);
            llama_batch_free(batch);
            llama_free(ctx);
            return std::numeric_limits<double>::quiet_NaN();
        }
        total_lp += lp;
    }

    llama_batch_free(batch);
    llama_free(ctx);
    return total_lp;
}
