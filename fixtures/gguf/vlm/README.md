# VLM fixtures

GGUFs consumed by `web/test/vlm-webgpu-generate.headless.mjs` and
`web/src/VlmWebGpuRuntimePanel.jsx`.  Not tracked in git — 175 MB +
99 MB — see `.gitignore` at the repo root.

## Download

```sh
mkdir -p ~/git/cognition/fixtures/gguf/vlm
cd ~/git/cognition/fixtures/gguf/vlm

curl -# -L -o SmolVLM-256M-Instruct-Q8_0.gguf \
    "https://huggingface.co/ggml-org/SmolVLM-256M-Instruct-GGUF/resolve/main/SmolVLM-256M-Instruct-Q8_0.gguf"

curl -# -L -o mmproj-SmolVLM-256M-Instruct-Q8_0.gguf \
    "https://huggingface.co/ggml-org/SmolVLM-256M-Instruct-GGUF/resolve/main/mmproj-SmolVLM-256M-Instruct-Q8_0.gguf"
```

Repo: <https://huggingface.co/ggml-org/SmolVLM-256M-Instruct-GGUF>.

The image fixture (`../images/mtmd-test.jpeg`) is small enough to
be tracked in git — same JPEG the upstream llama.cpp `mtmd/tests/`
uses.
