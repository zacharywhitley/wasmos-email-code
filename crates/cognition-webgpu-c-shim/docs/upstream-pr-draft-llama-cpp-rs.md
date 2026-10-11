# Draft PR — `utilityai/llama-cpp-rs`

Not yet submitted.

- **Base:** `utilityai/llama-cpp-rs:main`
- **Head:** `zacharywhitley/llama-cpp-rs:feat/ggml-webgpu-header-only`
- **Commits:** `d834d28`, `544bbb5` (2 commits, 2 files)

```
gh pr create \
  --repo utilityai/llama-cpp-rs \
  --base main \
  --head zacharywhitley:feat/ggml-webgpu-header-only \
  --title "llama-cpp-sys-2: package ggml-webgpu + expose GGML_WEBGPU_HEADER_ONLY" \
  --body-file <(sed -n '/^---$/,$p' crates/cognition-webgpu-c-shim/docs/upstream-pr-draft-llama-cpp-rs.md | tail -n +2)
```

---

Two small changes to unblock `wasm32-wasip2` builds of `llama-cpp-sys-2`:

1. **Add `/llama.cpp/ggml/src/ggml-webgpu/**/*` to the include list.** The
   `Cargo.toml` `include = [...]` allow-list enumerates each ggml backend
   dir; `ggml-webgpu` was omitted so `cargo publish` filtered its sources
   out. The header ships via a wildcard, so `cargo build --features
   webgpu` fails at the CMake step complaining about a missing source
   dir. One-line packaging fix.

2. **Read `GGML_WEBGPU_HEADER_ONLY_INCLUDE_DIR` in `build.rs` and forward
   it to CMake.** Non-empty value → passes
   `-DGGML_WEBGPU_HEADER_ONLY=ON` and the include dir through. Empty /
   unset → no-op. Depends on ggml-org/llama.cpp#28955 for the CMake
   option itself to exist; safe until then (empty env var = no flag).

Backwards compat: default env var unset → default CMake option `OFF` →
existing Dawn / Emscripten paths untouched.
