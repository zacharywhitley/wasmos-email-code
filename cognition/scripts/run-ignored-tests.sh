#!/usr/bin/env bash
#
# Fixture-configured runner for cognition's #[ignore]-gated
# integration tests. Written 2026-10-12 as the ADR-0029
# cognition-arc close-out "finish ignored tests" sub-arc.
#
# ## What it does
#
# Enumerates the ignored test suites whose fixture requirements
# can be satisfied by data that commonly lives on a cognition
# developer's workstation (cognition-models/, onnxruntime-wasm's
# vendored fixtures, brew's tesseract tessdata), and invokes each
# with the right env + feature flags.
#
# Each invocation prints its own `test result:` line so a human
# scanning the output can tally pass/fail.
#
# ## Prerequisites (checked below)
#
#   - OpenVINO installed (`brew install openvino`), reachable via
#     the ort/openvino dylib on dyld path.
#   - Tesseract installed (`brew install tesseract`); the brew
#     recipe places `eng.traineddata` at
#     `/opt/homebrew/share/tessdata/eng.traineddata` which this
#     script points `TESSDATA_PREFIX` at.
#   - A fixture ONNX accessible at
#     `~/git/cognition-models/e5-small-v2/model.onnx` (the generic
#     "a real ONNX we can load" fixture most tests fall back to).
#   - A MobileNetV2 ONNX at
#     `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx`
#     (the default path for the cross-engine argmax parity test).
#
# ## What's NOT covered
#
#   - Tests needing GGUF weight files (SmolLM2, Whistle, etc.) —
#     need the operator to download.
#   - Tests needing composed wasm artifacts built by
#     `crates/openvino-runtime-wasm-component/{build,compose}.sh`
#     — need a wasi-sdk + emcc toolchain the script doesn't
#     bootstrap.
#   - Tests needing a Mask2Former-Panoptic bundle under
#     `$PANOPTIC_BUNDLE_DIR` — operator-staged.
#   - Tests gated on OPENVINO_HW_CPU=1 etc. — these are
#     `unimplemented!("wire against conformance fixture")`
#     placeholders in `cognition-openvino-adapter::hardware_matrix`.
#
# ## Usage
#
#     bash scripts/run-ignored-tests.sh         # run everything configurable
#     bash scripts/run-ignored-tests.sh ort     # run only the ORT-adapter tests
#     bash scripts/run-ignored-tests.sh openvino # only openvino-adapter
#     bash scripts/run-ignored-tests.sh tesseract # only tesseract

set -euo pipefail

cd "$(dirname "$0")/.."

if ! command -v bash >/dev/null; then
  echo "bash required" >&2
  exit 1
fi

# ── Fixture paths ───────────────────────────────────────────────

E5_ONNX="$HOME/git/cognition-models/e5-small-v2/model.onnx"
MOBILENET_ONNX="$HOME/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx"
# inflect-nano encoder ONNX (sibling checkout — not a xet fetch,
# clone ~/git/inflect-tts/ to get it). Used by the cross-engine
# load-parity test which digests the ONNX bytes to prove both
# engines resolve to the same conceptual model TRI.
INFLECT_NANO_ONNX="$HOME/git/inflect-tts/inference-nodejs/models/nano/encoder.onnx"
TESSDATA="/opt/homebrew/share/tessdata/"
# In-tree TinyStories GGUF (90KB — the smallest llama.cpp-
# compatible model that's useful for the ggml-adapter smoke).
TINY_GGUF="$(cd "$(dirname "$0")/.." && pwd)/fixtures/gguf/TinyStories-656K.Q8_0.gguf"
# Downloaded on demand (gitignored, ~140MB).
# `hf download bartowski/SmolLM2-135M-Instruct-GGUF
# --include "*Q8_0*" --local-dir cognition/fixtures/gguf`.
SMOLLM_GGUF="$(cd "$(dirname "$0")/.." && pwd)/fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf"
# `hf download ggerganov/whisper.cpp ggml-tiny.en.bin
# --local-dir cognition/fixtures/whisper`.
WHISPER_GGML="$(cd "$(dirname "$0")/.." && pwd)/fixtures/whisper/ggml-tiny.en.bin"
# optimum-exported whisper. `hf download onnx-community/whisper-tiny.en
# onnx/encoder_model.onnx onnx/decoder_model.onnx tokenizer.json
# generation_config.json preprocessor_config.json config.json
# --local-dir cognition/fixtures/whisper-ort` then flatten:
# `cp fixtures/whisper-ort/onnx/{encoder,decoder}_model.onnx
# fixtures/whisper-ort/`.
WHISPER_ORT_DIR="$(cd "$(dirname "$0")/.." && pwd)/fixtures/whisper-ort"
# `hf download onnx-community/silero-vad onnx/model.onnx
# --local-dir cognition/fixtures/silero`.
SILERO_ONNX="$(cd "$(dirname "$0")/.." && pwd)/fixtures/silero/onnx/model.onnx"
# `hf download rhasspy/piper-voices
# en/en_US/lessac/medium/en_US-lessac-medium.onnx*
# --local-dir cognition/fixtures/piper` — stem matches both
# .onnx and .onnx.json siblings the native crate expects.
PIPER_STEM="$(cd "$(dirname "$0")/.." && pwd)/fixtures/piper/en/en_US/lessac/medium/en_US-lessac-medium"

check_fixture() {
  local label="$1" path="$2"
  if [[ ! -e "$path" ]]; then
    echo "WARN: $label missing at $path — related tests will skip" >&2
    return 1
  fi
  return 0
}

HAVE_E5=0; check_fixture "e5-small-v2 ONNX" "$E5_ONNX" && HAVE_E5=1
HAVE_MOBILENET=0; check_fixture "mobilenetv2 ONNX" "$MOBILENET_ONNX" && HAVE_MOBILENET=1
HAVE_INFLECT_NANO=0; check_fixture "inflect-nano encoder.onnx" "$INFLECT_NANO_ONNX" && HAVE_INFLECT_NANO=1
HAVE_TESSDATA=0; check_fixture "tessdata prefix" "${TESSDATA}eng.traineddata" && HAVE_TESSDATA=1
HAVE_TINY_GGUF=0; check_fixture "TinyStories GGUF" "$TINY_GGUF" && HAVE_TINY_GGUF=1
HAVE_SMOLLM_GGUF=0; check_fixture "SmolLM2-135M GGUF (optional)" "$SMOLLM_GGUF" && HAVE_SMOLLM_GGUF=1
HAVE_WHISPER_GGML=0; check_fixture "whisper.cpp ggml-tiny.en.bin" "$WHISPER_GGML" && HAVE_WHISPER_GGML=1
HAVE_SILERO=0; check_fixture "silero-vad ONNX" "$SILERO_ONNX" && HAVE_SILERO=1
HAVE_PIPER_STEM=0; check_fixture "piper native voice stem .onnx+.onnx.json" "${PIPER_STEM}.onnx" && check_fixture "piper native voice stem .onnx.json" "${PIPER_STEM}.onnx.json" && HAVE_PIPER_STEM=1
HAVE_WHISPER_ORT=0; check_fixture "whisper-ort encoder.onnx (optimum export)" "${WHISPER_ORT_DIR}/encoder_model.onnx" && check_fixture "whisper-ort tokenizer.json" "${WHISPER_ORT_DIR}/tokenizer.json" && HAVE_WHISPER_ORT=1

filter="${1:-all}"

run_ort() {
  [[ "$HAVE_E5" == "1" ]] || { echo "SKIP ort — no e5 ONNX fixture"; return; }
  echo "── cognition-ort-adapter (end_to_end_round_trip) ──"
  COGNITION_ORT_ADAPTER_TEST_ONNX="$E5_ONNX" \
    bash scripts/native-build.sh test -p cognition-ort-adapter \
    --test end_to_end_round_trip -- --ignored
  echo "── cognition-ort-adapter (integration_smoke) ──"
  COGNITION_ORT_ADAPTER_TEST_ONNX="$E5_ONNX" \
    bash scripts/native-build.sh test -p cognition-ort-adapter \
    --test integration_smoke -- --ignored
}

run_openvino() {
  [[ "$HAVE_E5" == "1" ]] || { echo "SKIP openvino — no e5 ONNX fixture"; return; }
  echo "── cognition-openvino-adapter (integration_smoke) ──"
  COGNITION_OPENVINO_ADAPTER_TEST_ONNX="$E5_ONNX" \
    bash scripts/native-build.sh test -p cognition-openvino-adapter \
    --test integration_smoke --features real-runtime -- --ignored
  echo "── cognition-openvino-adapter (conformance) ──"
  COGNITION_OPENVINO_ADAPTER_TEST_ONNX="$E5_ONNX" \
    bash scripts/native-build.sh test -p cognition-openvino-adapter \
    --test conformance --features real-runtime -- --ignored
  echo "── cognition-openvino-adapter-host (host_session_smoke, abstraction path) ──"
  COGNITION_OPENVINO_HOST_TEST_ONNX="$E5_ONNX" \
    bash scripts/native-build.sh test -p cognition-openvino-adapter-host \
    --test host_session_smoke -- --ignored
  if [[ "$HAVE_MOBILENET" == "1" ]]; then
    echo "── cognition-openvino-adapter (warm_inference_bench — MobileNetV2) ──"
    COGNITION_OPENVINO_ADAPTER_TEST_ONNX="$MOBILENET_ONNX" \
      bash scripts/native-build.sh test -p cognition-openvino-adapter \
      --test warm_inference_bench --features real-runtime -- --ignored
  fi
}

run_cross_engine() {
  [[ "$HAVE_MOBILENET" == "1" ]] || { echo "SKIP cross-engine — no MobileNet fixture"; return; }
  echo "── cognition-cross-engine-tests (mobilenet_argmax) ──"
  bash scripts/native-build.sh test -p cognition-cross-engine-tests \
    --features ort-vs-openvino --test ort_vs_openvino_mobilenet_argmax -- --ignored
  echo "── cognition-cross-engine-tests (ort_vs_openvino_planner) ──"
  bash scripts/native-build.sh test -p cognition-cross-engine-tests \
    --features ort-vs-openvino --test ort_vs_openvino_planner -- --ignored
  if [[ "$HAVE_INFLECT_NANO" == "1" ]]; then
    echo "── cognition-cross-engine-tests (ort_vs_openvino_load — inflect-nano parity) ──"
    COGNITION_CROSS_ENGINE_TEST_ONNX="$INFLECT_NANO_ONNX" \
      bash scripts/native-build.sh test -p cognition-cross-engine-tests \
      --features ort-vs-openvino --test ort_vs_openvino_load -- --ignored
  fi
}

run_tesseract() {
  [[ "$HAVE_TESSDATA" == "1" ]] || { echo "SKIP tesseract — no eng.traineddata"; return; }
  echo "── cognition-ocr-tesseract ──"
  TESSDATA_PREFIX="$TESSDATA" \
    bash scripts/native-build.sh test -p cognition-ocr-tesseract \
    --features linked -- --ignored
}

run_ggml() {
  [[ "$HAVE_TINY_GGUF" == "1" ]] || { echo "SKIP ggml — no TinyStories GGUF"; return; }
  echo "── cognition-ggml-adapter (candidate_logprob — TinyStories) ──"
  COGNITION_GGML_TEST_MODEL="$TINY_GGUF" \
    bash scripts/native-build.sh test -p cognition-ggml-adapter \
    --features llama-cpp --test candidate_logprob
  if [[ "$HAVE_SMOLLM_GGUF" == "1" ]]; then
    echo "── cognition-ggml-adapter (candidate_logprob — SmolLM2 larger-vocab) ──"
    COGNITION_GGML_TEST_MODEL="$SMOLLM_GGUF" \
      bash scripts/native-build.sh test -p cognition-ggml-adapter \
      --features llama-cpp --test candidate_logprob
  fi
}

run_llama_e2e() {
  [[ "$HAVE_SMOLLM_GGUF" == "1" ]] || { echo "SKIP llama-e2e — no SmolLM2 GGUF"; return; }
  if [[ ! -e "$(pwd)/dist/text-generation.llama.wasm" ]]; then
    echo "── building dist/text-generation.llama.wasm (one-time setup) ──"
    bash scripts/build-text-generation-component-llama.sh >/dev/null 2>&1 \
      || { echo "FAIL llama-e2e — build-text-generation-component-llama.sh failed; needs cargo-component + wasi-preview1-component-adapter-provider 46.0.1 artefacts"; return; }
  fi
  echo "── cognition-llama-runtime-host (end_to_end — SmolLM2 + composed llama wasm) ──"
  COGNITION_GGML_TEST_MODEL="$SMOLLM_GGUF" \
    bash scripts/native-build.sh test -p cognition-llama-runtime-host \
    --test end_to_end
}

run_piper() {
  local piper_wasm="$(pwd)/dist/piper.static-table.wasm"
  local piper_voice="$HOME/git/cognition-models/piper-voice/model.onnx"
  if [[ ! -e "$piper_wasm" ]]; then
    echo "SKIP piper (composed) — wasm missing at $piper_wasm (run bash scripts/compose.sh piper)"
  elif [[ ! -e "$piper_voice" ]]; then
    echo "SKIP piper (composed) — voice fixture missing at $piper_voice (run cognition-models/piper-voice/fetch.sh)"
  else
    echo "── cognition-openai-server (audio_composed_piper — HTTP → composed piper wasm) ──"
    RUN_COMPOSED_PIPER_SMOKE=1 \
      bash scripts/native-build.sh test -p cognition-openai-server \
      --test audio_composed_piper
  fi
  if [[ "$HAVE_PIPER_STEM" == "1" ]]; then
    echo "── cognition-piper (native smoke — trivial phonemizer) ──"
    COGNITION_PIPER_VOICE="$PIPER_STEM" \
      bash scripts/native-build.sh test -p cognition-piper \
      --test smoke -- --ignored
  else
    echo "SKIP piper (native) — stem fixtures missing (see WHISPER_GGML/PIPER_STEM comments)"
  fi
}

run_whisper() {
  [[ "$HAVE_WHISPER_GGML" == "1" ]] || { echo "SKIP whisper — no ggml-tiny.en.bin"; return; }
  echo "── cognition-whisper-cpp (smoke — PCM16 silence) ──"
  COGNITION_WHISPER_MODEL="$WHISPER_GGML" \
    bash scripts/native-build.sh test -p cognition-whisper-cpp \
    --features whisper-cpp --test smoke -- --ignored
}

run_silero() {
  [[ "$HAVE_SILERO" == "1" ]] || { echo "SKIP silero — no silero_vad ONNX"; return; }
  echo "── cognition-silero-vad (smoke — load + silence) ──"
  COGNITION_SILERO_VAD_ONNX="$SILERO_ONNX" \
    bash scripts/native-build.sh test -p cognition-silero-vad \
    --test smoke -- --ignored
}

run_whisper_ort() {
  [[ "$HAVE_WHISPER_ORT" == "1" ]] || { echo "SKIP whisper-ort — no optimum-exported dir"; return; }
  echo "── cognition-whisper-ort (smoke — encoder + decoder on silence) ──"
  COGNITION_WHISPER_ORT_MODEL_DIR="$WHISPER_ORT_DIR" \
    bash scripts/native-build.sh test -p cognition-whisper-ort \
    --test smoke -- --ignored
}

run_tooling() {
  # ffmpeg + espeak-ng ignored smokes — both brew-installable
  # tools, each unlocked by its presence on $PATH; the test
  # body probes and skips cleanly otherwise. No extra fixture
  # staging needed.
  echo "── cognition-ffmpeg-encoder (encode_pcm_to_mp3_end_to_end) ──"
  bash scripts/native-build.sh test -p cognition-ffmpeg-encoder --lib -- --ignored
  echo "── cognition-phonemize (espeak_ng_phonemizes_hello_to_nonempty_ipa) ──"
  bash scripts/native-build.sh test -p cognition-phonemize --lib -- --ignored
}

run_panoptic() {
  # Needs:
  #   - dist/detect.composed.wasm (bash scripts/compose-detect-native.sh)
  #   - $PANOPTIC_BUNDLE_DIR with:
  #       yolov8n/model.onnx    (ONNX detector; COCO80)
  #       yolov8n/labels.json   (flat JSON array of 80 class names)
  #       labels.json           (same file at bundle root for the adapter)
  local wasm="$(pwd)/dist/detect.composed.wasm"
  local bundle="$(pwd)/fixtures/panoptic"
  if [[ ! -e "$wasm" ]]; then
    echo "── building dist/detect.composed.wasm ──"
    bash scripts/compose-detect-native.sh >/dev/null 2>&1 \
      || { echo "FAIL panoptic — compose-detect-native.sh failed"; return; }
  fi
  if [[ ! -e "$bundle/yolov8n/model.onnx" ]] || [[ ! -e "$bundle/labels.json" ]]; then
    echo "SKIP panoptic — fixture missing at $bundle (see runner comment for yolov8n + labels)"
    return
  fi
  echo "── cognition-capability-adapter-detect-panoptic (panoptic_bundle_smoke) ──"
  PANOPTIC_BUNDLE_DIR="$bundle" \
    PANOPTIC_COMPONENT_WASM="$wasm" \
    bash scripts/native-build.sh test -p cognition-capability-adapter-detect-panoptic \
    --features composed-wasm --lib panoptic_bundle_smoke -- --ignored
}

run_openvino_composed() {
  local build_dir="$(pwd)/crates/openvino-runtime-wasm-component/build"
  local need=0
  for name in composed_openvino_wasi_nn.wasm composed_openvino_inference.wasm openvino_runtime_component.wasm; do
    if [[ ! -e "$build_dir/$name" ]]; then need=1; fi
  done
  if [[ "$need" == "1" ]]; then
    if [[ ! -d "$HOME/git/openvino-wasi-spike/openvino/bin/ia32/Release" ]]; then
      echo "SKIP openvino-composed — ~/git/openvino-wasi-spike/ not built (clone + build before using this filter)"
      return
    fi
    if [[ ! -d "$HOME/.tegmentum/wsvm/34" ]]; then
      echo "SKIP openvino-composed — wasi-sdk 34 not at ~/.tegmentum/wsvm/34"
      return
    fi
    echo "── building composed OpenVINO wasm artifacts (one-time, ~5min) ──"
    bash scripts/build-openvino-composed.sh >/dev/null 2>&1 \
      || { echo "FAIL openvino-composed — build-openvino-composed.sh failed"; return; }
  fi
  echo "── cognition-openvino-adapter-host (composed_wasm_invoke — wasi:nn graph.load) ──"
  bash scripts/native-build.sh test -p cognition-openvino-adapter-host \
    --test composed_wasm_invoke -- --ignored
  echo "── cognition-openvino-adapter-host (composed_wasm_instantiate — 3 variants) ──"
  bash scripts/native-build.sh test -p cognition-openvino-adapter-host \
    --test composed_wasm_instantiate -- --ignored
}

run_wasi_nn() {
  local guest="$(pwd)/target/wasm32-wasip1/release/wasi_nn_executorch_mobilenet_smoke.wasm"
  if [[ ! -e "$guest" ]]; then
    echo "── building guest component via build-wasi-nn-executorch-mobilenet-smoke.sh ──"
    bash scripts/build-wasi-nn-executorch-mobilenet-smoke.sh >/dev/null 2>&1 \
      || { echo "FAIL wasi-nn — build-wasi-nn-executorch-mobilenet-smoke.sh failed"; return; }
  fi
  echo "── cognition-wasi-nn-native-host-w48 (wasi_guest_smoke — embedder + wasi:nn) ──"
  bash scripts/native-build.sh test -p cognition-wasi-nn-native-host-w48 \
    --test wasi_guest_smoke -- --ignored
}

case "$filter" in
  all)
    run_ort
    run_openvino
    run_cross_engine
    run_tesseract
    run_ggml
    run_llama_e2e
    run_piper
    run_whisper
    run_whisper_ort
    run_silero
    run_wasi_nn
    run_openvino_composed
    run_panoptic
    run_tooling
    ;;
  ort)               run_ort ;;
  openvino)          run_openvino ;;
  cross)             run_cross_engine ;;
  tesseract)         run_tesseract ;;
  ggml)              run_ggml ;;
  llama)             run_llama_e2e ;;
  piper)             run_piper ;;
  whisper)           run_whisper ;;
  whisper-ort)       run_whisper_ort ;;
  silero)            run_silero ;;
  wasi-nn)           run_wasi_nn ;;
  openvino-composed) run_openvino_composed ;;
  panoptic)          run_panoptic ;;
  tooling)           run_tooling ;;
  *)
    echo "unknown filter: $filter (use: all / ort / openvino / cross / tesseract / ggml / llama / piper / whisper / whisper-ort / silero / wasi-nn / openvino-composed / panoptic / tooling)" >&2
    exit 1
    ;;
esac
