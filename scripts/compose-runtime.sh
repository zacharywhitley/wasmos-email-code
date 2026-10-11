#!/usr/bin/env bash
# Adopt-mode composition: plug the wasi-rs shim stack into a
# cognition composed component, then wasmcm-transpile the result so
# it can be served over `fetch()` alongside the raw
# `wasmcm_runtime_guest.wasm`.
#
# The base composed component (`inflect.composed.wasm`) is produced
# by the M7 `scripts/compose.sh` pipeline; this script consumes it,
# does NOT rebuild it. `scripts/compose.sh` remains the source of
# truth for the jco-consumed FULL composition; `compose-runtime.sh`
# extends it for the adopt-mode browser lane.
#
# The two paths co-exist:
#   * jco path      — reads `inflect.composed.wasm` directly (wasi:*
#                     unresolved; jco supplies stubs). Regression
#                     control; do NOT modify this side.
#   * adopt path    — this script. Adds `inflect.runtime.wasm` (wac-
#                     composed with the wasi-rs shim stack) and
#                     `inflect.runtime.transpiled.wasm` (wasmcm-transpiled
#                     so the browser can instantiate it via the raw
#                     runtime-guest lane).
#
# Time-cap note: the wac composition below only runs for `inflect`;
# Detect / Embed / Embed-e5 adopt-mode variants are not in scope for
# the M6 slice this script lands with.

set -euo pipefail

# Componentize helper for crates migrated off `cargo component` to
# `cargo build` + `wasm-tools component new --adapt`. Recipe:
# `[[cargo-component-migration-recipe]]`.
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

# Provider selection (M13.6 Phase D). Default `ort` mirrors the
# pre-M13 behavior: consume $TARGET/inflect.composed.wasm (the ORT-
# provider composition produced by scripts/compose.sh). Setting
# --provider=tvm-wasm switches the input to $TARGET/inflect.composed.tvm.wasm
# (the TVM-provider composition, still with the host:tvm-runtime import
# open) and additionally plugs in the wasm TVM runtime component to
# satisfy that import fully inside the wasm world. Both outputs share
# the downstream wasi-shim + wasmcm-transpile pipeline.
PROVIDER="ort"
STOP_AFTER="all"
for arg in "$@"; do
    case "$arg" in
        --provider=*) PROVIDER="${arg#*=}" ;;
        --stop-after=*) STOP_AFTER="${arg#*=}" ;;
        *) echo "unknown arg: $arg (expected --provider={ort,tvm-wasm,tvm-webgpu,tvm-webgpu-full,wasi-nn-tvm-webgpu,wasi-nn-tvm-webgpu-full,wasi-nn-ort-webgpu,wasi-nn-ort-mobilenet-smoke,wasi-nn-litert-static-cpu,wasi-nn-image-classify-litert} [--stop-after={compose,all}])" >&2; exit 2 ;;
    esac
done
case "$STOP_AFTER" in
    compose|all) ;;
    *)
        echo "error: --stop-after must be one of compose|all (got '$STOP_AFTER')" >&2
        exit 2
        ;;
esac
case "$PROVIDER" in
    ort|tvm-wasm|tvm-webgpu|tvm-webgpu-full|wasi-nn-tvm-webgpu|wasi-nn-tvm-webgpu-full|wasi-nn-ort-webgpu|wasi-nn-ort-mobilenet-smoke|wasi-nn-litert-static-cpu|wasi-nn-image-classify-litert) ;;
    *)
        echo "error: --provider must be one of ort, tvm-wasm, tvm-webgpu, tvm-webgpu-full, wasi-nn-tvm-webgpu, wasi-nn-tvm-webgpu-full, wasi-nn-ort-webgpu, wasi-nn-ort-mobilenet-smoke, wasi-nn-litert-static-cpu, wasi-nn-image-classify-litert (got '$PROVIDER')" >&2
        exit 2
        ;;
esac

TARGET=target/wasm32-wasip1/release

# ── wasi-nn-ort-mobilenet-smoke: native compose (no wasi-shim/transpile) ─
#
# Fast-path branch introduced at M17.8. This variant produces a
# `wasi:cli/command`-shaped artifact runnable directly under browser-wit's
# standalone `browser-webgpu-host` wasmtime binary — no wasi-rs shim
# stack, no wasmcm-transpile. Same mode as M18.9-A's cognition-native
# wasi-nn-tvm compose (scripts/compose-wasi-nn-smoke.sh --mode=native),
# but for the wasi-nn-ORT satisfier + a single-model consumer smoke.
#
# Compose shape:
#   wasi-nn-ort-mobilenet-smoke consumer   (imports wasi:nn, exports wasi:cli/run)
#     + inflect.composed.wasi-nn-ort-webgpu.wasm   (M17.7 provider stack)
#   ─────────────────────────────────────
#   inflect.native.wasi-nn-ort-mobilenet.wasm    (wasi:cli/command outer world)
#
# Prerequisite: bash scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu
# must have produced $TARGET/inflect.composed.wasi-nn-ort-webgpu.wasm.
# That step builds the M17.4-6 satisfier + wac-plugs the upstream
# ORT-wasm runtime component (which exports host:onnx-runtime).
#
# Runs under:
#   browser-webgpu-host --dir /path/to/fixtures:/models \
#     $TARGET/inflect.native.wasi-nn-ort-mobilenet.wasm \
#     /models/mobilenetv2.ort /models/mobilenetv2_sample.bin
if [ "$PROVIDER" = "wasi-nn-ort-mobilenet-smoke" ]; then
    PROVIDER_STACK="$TARGET/inflect.composed.wasi-nn-ort-webgpu.wasm"
    if [ ! -f "$PROVIDER_STACK" ]; then
        echo "error: $PROVIDER_STACK missing — build the M17.7 wasi-nn-ort provider stack first:" >&2
        echo "       bash scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu" >&2
        exit 1
    fi

    # Migrated off `cargo component build` — see the
    # `[[cargo-component-migration-recipe]]` memory. Helper does
    # cargo build + `wasm-tools component new --adapt` in one call,
    # writing the componentized wasm in place at the standard cargo
    # output path.
    componentize_crate wasi-nn-ort-mobilenet-smoke
    SMOKE="$TARGET/wasi_nn_ort_mobilenet_smoke.wasm"
    if [ ! -f "$SMOKE" ]; then
        echo "error: smoke consumer wasm missing: $SMOKE" >&2
        exit 1
    fi
    echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

    OUT="$TARGET/inflect.native.wasi-nn-ort-mobilenet.wasm"
    # plan-v1 compose (task #1164 Category B)
    # shellcheck source=./lib/plan-compose.sh
    . "$(dirname "$0")/lib/plan-compose.sh"
    plan_compose_pair \
        --package cognition:wasi-nn-ort-mobilenet-native@0.1.0 \
        --smoke "$SMOKE" \
        --plug provider="$PROVIDER_STACK" \
        --output "$OUT"
    echo "    wrote $OUT ($(du -h "$OUT" | cut -f1))"

    echo "==> outer world imports/exports:"
    wasm-tools component wit "$OUT" | grep -E "^  (import|export)" || true

    echo
    echo "done."
    exit 0
fi

WASI_RS_DIST="${WASI_RS_DIST:-$HOME/git/wasi-rs/dist}"
WASM_CM_ROOT="${WASM_CM_ROOT:-$HOME/git/wasm-cm}"
WASMCM_TRANSPILE="${WASMCM_TRANSPILE:-$WASM_CM_ROOT/target/release/wasmcm-transpile}"
# RUNTIME_GUEST_RAW: default to the SHA-pinned DEPLOYED copy under
# web/public/runtime/ (kept in lockstep with
# web/scripts/vendored-binaries.json). Historically this defaulted to
# the wasm-cm build tree, which caused wire-drift traps like
# `canonical: type mismatch: expected option, got result` at bench time
# whenever the local wasm-cm HEAD had rolled forward past the pinned
# ref without the vendored manifest being bumped (npm run adopt:copy-
# assets -- --accept-source). Pointing at the deployed copy by default
# guarantees the transpiled artifact and the runtime the bench loads
# were built from the same wasm-cm SHA. Override with
# RUNTIME_GUEST_RAW=/path/to/foreign.wasm; the pre-flight below refuses
# to proceed on a manifest drift unless RUNTIME_GUEST_ACCEPT_DRIFT=1.
DEPLOYED_RUNTIME_GUEST="web/public/runtime/wasmcm_runtime_guest.wasm"
RUNTIME_GUEST_RAW="${RUNTIME_GUEST_RAW:-$DEPLOYED_RUNTIME_GUEST}"

WASI_P2_IO="$WASI_RS_DIST/wasi_p2_io.component.wasm"
WASI_P2_CLI="$WASI_RS_DIST/wasi_p2_cli.component.wasm"
WASI_P2_CLOCKS="$WASI_RS_DIST/wasi_p2_clocks.component.wasm"
WASI_P2_RANDOM="$WASI_RS_DIST/wasi_p2_random.component.wasm"
WASI_P2_FILESYSTEM="$WASI_RS_DIST/wasi_p2_filesystem.component.wasm"

# ── Pre-flight: RUNTIME_GUEST_RAW vs vendored-binaries.json ────────────
#
# The wasmcm-transpile step below embeds runtime-guest wire assumptions
# into $INFLECT_ADOPT_TRANSPILED. The bench and dev-server then load
# `web/public/runtime/wasmcm_runtime_guest.wasm` (SHA-pinned by
# web/scripts/vendored-binaries.json) to actually execute it. If the
# RUNTIME_GUEST_RAW fed to wasmcm-transpile differs from the deployed
# copy, callers see `canonical: type mismatch: expected option, got
# result` (or similar) at bench time — a trap that has burned multiple
# agents at 30+ min diagnosis each. Catch the drift early with a SHA
# compare against the pinned manifest, BEFORE any transpile or wac step
# (and before the wasmcm-transpile / wasi-rs existence checks, so the
# operator gets the specific drift diagnostic even in a partial setup).
if [ "$STOP_AFTER" != "compose" ] && [ ! -f "$RUNTIME_GUEST_RAW" ]; then
    echo "error: adopt-mode input missing: $RUNTIME_GUEST_RAW" >&2
    if [ "$RUNTIME_GUEST_RAW" = "$DEPLOYED_RUNTIME_GUEST" ]; then
        echo "       The deployed runtime-guest is missing. Restore it with:" >&2
        echo "         (cd web && npm run runtime:copy-assets)" >&2
        echo "       or override RUNTIME_GUEST_RAW=<path-to-wasmcm_runtime_guest.wasm>." >&2
    else
        echo "       Set RUNTIME_GUEST_RAW to a valid wasmcm_runtime_guest.wasm path." >&2
    fi
    echo "       (Pass --stop-after=compose to skip the adopt-mode pipeline and" >&2
    echo "        produce only the wac-plug composed artifact.)" >&2
    exit 1
fi
VENDORED_MANIFEST="web/scripts/vendored-binaries.json"
if [ -f "$VENDORED_MANIFEST" ] && command -v shasum >/dev/null 2>&1 && command -v node >/dev/null 2>&1; then
    EXPECTED_SHA="$(node -e "
        const fs = require('fs');
        const m = JSON.parse(fs.readFileSync('$VENDORED_MANIFEST', 'utf8'));
        const e = (m.entries || []).find(e => e.path === '$DEPLOYED_RUNTIME_GUEST');
        if (!e) { process.exit(0); }
        process.stdout.write(e.sha256);
    " 2>/dev/null || echo "")"
    if [ -n "$EXPECTED_SHA" ]; then
        ACTUAL_SHA="$(shasum -a 256 "$RUNTIME_GUEST_RAW" | awk '{print $1}')"
        if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
            echo "error: RUNTIME_GUEST_RAW does NOT match the pinned manifest." >&2
            echo "       RUNTIME_GUEST_RAW : $RUNTIME_GUEST_RAW" >&2
            echo "         actual  sha256:  $ACTUAL_SHA" >&2
            echo "       $VENDORED_MANIFEST -> $DEPLOYED_RUNTIME_GUEST" >&2
            echo "         pinned  sha256:  $EXPECTED_SHA" >&2
            echo >&2
            echo "       This is the RUNTIME_GUEST_RAW/vendored-binary drift trap." >&2
            echo "       If transpile proceeded, callers would hit a cryptic" >&2
            echo "       'canonical: type mismatch' (or similar) at bench time." >&2
            echo >&2
            echo "       Fix by ONE of:" >&2
            echo "         1. Rebuild the deployed copy from source and restore it:" >&2
            echo "              (cd web && npm run runtime:copy-assets)" >&2
            echo "         2. Roll the manifest forward to your build (if wasm-cm" >&2
            echo "            HEAD is the intended new pin — coordinate with the" >&2
            echo "            other adopt-mode benches first):" >&2
            echo "              (cd web && npm run runtime:copy-assets -- --accept-source)" >&2
            echo "         3. Bypass the check (bench numbers will be untrusted):" >&2
            echo "              RUNTIME_GUEST_ACCEPT_DRIFT=1 bash scripts/compose-runtime.sh $*" >&2
            if [ "${RUNTIME_GUEST_ACCEPT_DRIFT:-0}" = "1" ]; then
                echo >&2
                echo "warning: RUNTIME_GUEST_ACCEPT_DRIFT=1 set — proceeding anyway." >&2
                echo "         Transpiled output may trap at bench time." >&2
            else
                exit 1
            fi
        fi
    fi
fi

# Remaining adopt-mode prerequisites (RUNTIME_GUEST_RAW already
# checked by the pre-flight above).  Skipped under
# `--stop-after=compose` — that path produces only the wac-plug
# composed artifact and stops before the adopt-mode pipeline.
if [ "$STOP_AFTER" != "compose" ]; then
    for f in "$WASI_P2_IO" "$WASI_P2_CLI" "$WASI_P2_CLOCKS" "$WASI_P2_RANDOM" \
             "$WASI_P2_FILESYSTEM" "$WASMCM_TRANSPILE"; do
        if [ ! -f "$f" ]; then
            echo "error: adopt-mode input missing: $f" >&2
            echo "       Set WASI_RS_DIST / WASM_CM_ROOT / WASMCM_TRANSPILE to override." >&2
            echo "       (Pass --stop-after=compose to skip the adopt-mode pipeline.)" >&2
            exit 1
        fi
    done
fi

if [ "$PROVIDER" = "wasi-nn-ort-webgpu" ]; then
    # M17.7 — wasi-nn ORT provider stack (second wasi:nn satisfier,
    # sibling to M16's TVM-backed pair). The socket is the wasi-nn ORT
    # satisfier component (M17.4-6) which exports wasi:nn/* and imports
    # host:onnx-runtime/runtime@0.1.0; the plug is the browser-webgpu-
    # flavored ORT-wasm runtime component authored upstream at
    # `~/git/onnxruntime-wasm/`. After the wasmos-compose pair below,
    # the composed artifact exports wasi:nn/* and imports
    # browser:webgpu@0.8.0 + wasi:* — ready for a wasi:nn CONSUMER
    # (out of scope for M17.7; M17.8 authors a smoke consumer).
    #
    # Producer-side note (M17 plan §5.1 branch (c)): as of M17 authoring
    # the upstream ORT-wasm ships as driver-shape (wasi:cli/run only),
    # not with a host:onnx-runtime export. Cognition scaffolds the
    # satisfier + this compose seam now; the compose step below is
    # gated on an ORT-wasm-side follow-up that exports
    # host:onnx-runtime/runtime@0.1.0 (see
    # docs/milestone-17-api-mapping.md §8 for the recommended
    # producer-side steps). When that lands, drop the artifact at
    # $ORT_WASM_RT and this branch closes the loop.
    INFLECT_COMPOSED_INPUT="$TARGET/wasi-nn-ort-webgpu.wasm"
    INFLECT_COMPOSED="$TARGET/inflect.composed.wasi-nn-ort-webgpu.wasm"
    # The producer-side ORT-wasm runtime component (once it exports
    # host:onnx-runtime). Env-var overridable so ORT-wasm-side agents
    # can point at their local build tree during authoring.
    ORT_WASM_RT="${ORT_WASM_RT:-$HOME/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm}"
    BUILD_SCRIPT="crates/wasi-nn-ort-component/scripts/build-variant-webgpu.sh"
    WASI_NN_HINT="(M17.4-6 wasi-nn ORT satisfier — browser-webgpu variant)"

    if [ ! -f "$INFLECT_COMPOSED_INPUT" ]; then
        echo "error: $INFLECT_COMPOSED_INPUT missing — build the wasi-nn ORT satisfier component (M17.4-6) first." >&2
        echo "       $WASI_NN_HINT" >&2
        echo "       Run: bash $BUILD_SCRIPT" >&2
        exit 1
    fi
    if [ ! -f "$ORT_WASM_RT" ]; then
        echo "error: $ORT_WASM_RT missing — the upstream ORT-wasm runtime component (host:onnx-runtime exporter) is required to close the compose loop." >&2
        echo "       Producer-side follow-up per docs/milestone-17-api-mapping.md §8:" >&2
        echo "         1. Vendor host:onnx-runtime@0.1.0 WIT into ~/git/onnxruntime-wasm/." >&2
        echo "         2. Extend its world to export host:onnx-runtime/runtime@0.1.0." >&2
        echo "         3. Refactor src/driver/driver_main.cc into a wit-bindgen-c Guest impl." >&2
        echo "       Set ORT_WASM_RT to override the search path." >&2
        exit 1
    fi

    # Guard: producer-side artifact must EXPORT host:onnx-runtime/runtime.
    # If it doesn't (e.g. the driver-shape artifact from Phase 3), tell the
    # user which producer-side step is missing and exit cleanly rather
    # than emitting a mysterious wac error.
    if ! wasm-tools component wit "$ORT_WASM_RT" 2>/dev/null | grep -q "export host:onnx-runtime"; then
        echo "error: $ORT_WASM_RT does not export host:onnx-runtime/runtime@0.1.0." >&2
        echo "       As of M17 authoring the upstream ORT-wasm ships driver-shape only" >&2
        echo "       (wasi:cli/run export). Producer-side follow-up needed — see" >&2
        echo "       docs/milestone-17-api-mapping.md §8." >&2
        exit 1
    fi

    # plan-v1 compose (task #1164 Category B) — inflect + ORT rt
    # shellcheck source=./lib/plan-compose.sh
    . "$(dirname "$0")/lib/plan-compose.sh"
    plan_compose_pair \
        --package cognition:wasi-nn-ort-provider-stack@0.1.0 \
        --smoke "$INFLECT_COMPOSED_INPUT" \
        --plug ort-rt="$ORT_WASM_RT" \
        --output "$INFLECT_COMPOSED"
    echo "    wrote $INFLECT_COMPOSED ($(du -h "$INFLECT_COMPOSED" | cut -f1))"
elif [ "$PROVIDER" = "wasi-nn-litert-static-cpu" ]; then
    # LiteRT wasm-static adopt-mode. Consumes the pre-fused artifact
    # from `scripts/compose-wasi-nn-litert-static-cpu.sh` — smoke
    # consumer + wasi-nn-litert-component satisfier + wasm-side
    # litert-runtime-component already wac-plugged together into a
    # single wasm that imports ONLY wasi:*. No provider-level wac plug
    # here; the shared wasi-shim + wasmcm-transpile + publish steps
    # below carry it the rest of the way into the browser lane.
    #
    # Composed artifact exports:
    #   tegmentum:wasi-nn-litert-mobilenet-smoke/tester (the entry
    #     point the browser bench invokes via callExport)
    #   wasi:cli/run@0.2.3 (unused in the bench path, present because
    #     the smoke crate declares cli:command shape)
    #
    # Fixture: $HOME/git/cognition-models/mobilenet-v2-litert/*.{tflite,sample.bin}
    # Gold: argmax=795 argmax_value=0.3838 (mirrors the native
    # bench-wasi-nn-litert-*.sh line contract).
    INFLECT_COMPOSED="$TARGET/wasi-nn-litert-static-composed.wasm"
    if [ ! -f "$INFLECT_COMPOSED" ]; then
        echo "error: $INFLECT_COMPOSED missing — build the LiteRT wasm-static composed artifact first:" >&2
        echo "       bash scripts/compose-wasi-nn-litert-static-cpu.sh" >&2
        exit 1
    fi
    echo "==> using pre-fused $INFLECT_COMPOSED ($(du -h "$INFLECT_COMPOSED" | cut -f1))"
elif [ "$PROVIDER" = "wasi-nn-image-classify-litert" ]; then
    # wasi-nn-image-classify + LiteRT adopt-mode. Consumes the pre-fused
    # artifact from `scripts/compose-wasi-nn-image-classify-litert.sh`
    # — image-classify smoke + wasi-nn-litert-component + XNNPACK-armed
    # runtime, wac-plugged into a single wasm that imports wasi:* AND
    # wasmos:image/{image,types}@0.1.0. The shared wasi-shim +
    # wasmcm-transpile steps below fold the wasi:* imports into
    # wasip2:host/primitives@0.1.0; the wasmos:image imports are
    # PRESERVED (they're not wasi:* so the shim doesn't touch them)
    # and satisfied at instantiate time by
    # `configureRuntimePipeline({ wasmosImageEnabled: true })` in the
    # bench driver, which wires the sharp-backed router landed in
    # `web/src/runtime/wasmos-image-impl.js` (commit db2a9df).
    #
    # Composed artifact exports:
    #   tegmentum:wasi-nn-image-classify-smoke/tester (the classify(
    #     image-path, model-path) entry point the bench invokes via
    #     callExport)
    #   wasi:cli/run@0.2.3
    #
    # Fixture: on-the-fly synthetic gradient PNG at /tmp; model at
    # $HOME/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224.tflite.
    INFLECT_COMPOSED="$TARGET/wasi-nn-image-classify-litert-composed.wasm"
    if [ ! -f "$INFLECT_COMPOSED" ]; then
        echo "error: $INFLECT_COMPOSED missing — build first:" >&2
        echo "       bash scripts/compose-wasi-nn-image-classify-litert.sh" >&2
        exit 1
    fi
    echo "==> using pre-fused $INFLECT_COMPOSED ($(du -h "$INFLECT_COMPOSED" | cut -f1))"
elif [ "$PROVIDER" = "wasi-nn-tvm-webgpu" ] || [ "$PROVIDER" = "wasi-nn-tvm-webgpu-full" ]; then
    # M16.7 — wasi-nn provider stack. The socket is the wasi-nn satisfier
    # component (M16.3-6) which exports wasi:nn/* and imports
    # host:tvm-runtime; the plug is the browser:webgpu-flavored TVM
    # runtime (M15.5/15.7). After the wasmos-compose pair below, the
    # composed artifact exports wasi:nn/* and imports
    # browser:webgpu@0.8.0 + wasi:* — ready for a wasi:nn CONSUMER
    # (out of scope for M16.7; M16.9 authors a hand-written smoke
    # consumer). Downstream we still
    # run the wasi-shim + wasmcm-transpile pipeline so browsers can
    # instantiate the provider stack via the raw runtime-guest lane.
    if [ "$PROVIDER" = "wasi-nn-tvm-webgpu-full" ]; then
        INFLECT_COMPOSED_INPUT="$TARGET/wasi-nn-tvm-full.wasm"
        INFLECT_COMPOSED="$TARGET/inflect.composed.wasi-nn-tvm-webgpu-full.wasm"
        TVM_RT_VARIANT="$TARGET/tvm-runtime-component-vits-webgpu-full.wasm"
        BUILD_SCRIPT="crates/tvm-runtime-component/scripts/build-vits-variant-webgpu-full.sh"
        WASI_NN_HINT="(M16.3-6 wasi-nn satisfier — full-WebGPU variant)"
    else
        INFLECT_COMPOSED_INPUT="$TARGET/wasi-nn-tvm-hybrid.wasm"
        INFLECT_COMPOSED="$TARGET/inflect.composed.wasi-nn-tvm-webgpu.wasm"
        TVM_RT_VARIANT="$TARGET/tvm-runtime-component-vits-webgpu.wasm"
        BUILD_SCRIPT="crates/tvm-runtime-component/scripts/build-vits-variant-webgpu.sh"
        WASI_NN_HINT="(M16.3-6 wasi-nn satisfier — hybrid CPU-encoder + WebGPU-decoder variant)"
    fi

    if [ ! -f "$INFLECT_COMPOSED_INPUT" ]; then
        echo "error: $INFLECT_COMPOSED_INPUT missing — build the wasi-nn satisfier component (M16.3-6) first." >&2
        echo "       $WASI_NN_HINT" >&2
        exit 1
    fi
    if [ ! -f "$TVM_RT_VARIANT" ]; then
        echo "error: $TVM_RT_VARIANT missing — run \`bash $BUILD_SCRIPT\`" >&2
        if [ "$PROVIDER" = "wasi-nn-tvm-webgpu-full" ]; then
            echo "       (the VITS TVM full-WebGPU encoder + decoder variant; M14.10 follow-on)." >&2
        else
            echo "       (the VITS TVM hybrid CPU-encoder + WebGPU-decoder variant; M14.8)." >&2
        fi
        exit 1
    fi

    # plan-v1 compose (task #1164 Category B) — inflect + TVM rt variant
    # shellcheck source=./lib/plan-compose.sh
    . "$(dirname "$0")/lib/plan-compose.sh"
    plan_compose_pair \
        --package "cognition:wasi-nn-tvm-provider-${PROVIDER}@0.1.0" \
        --smoke "$INFLECT_COMPOSED_INPUT" \
        --plug tvm-rt="$TVM_RT_VARIANT" \
        --output "$INFLECT_COMPOSED"
    echo "    wrote $INFLECT_COMPOSED ($(du -h "$INFLECT_COMPOSED" | cut -f1))"
elif [ "$PROVIDER" = "tvm-wasm" ] || [ "$PROVIDER" = "tvm-webgpu" ] || [ "$PROVIDER" = "tvm-webgpu-full" ]; then
    INFLECT_COMPOSED_INPUT="$TARGET/inflect.composed.tvm.wasm"
    if [ "$PROVIDER" = "tvm-webgpu" ]; then
        # M14 sub-task 14.9 — hybrid CPU-encoder + WebGPU-decoder
        # variant. Same input composed component as tvm-wasm (both share
        # the inference-provider-tvm layer that imports
        # host:tvm-runtime); the differences land at the plug step
        # (different runtime component with the browser:webgpu import
        # attached) and in the composed output name.
        #
        # M15.5/15.6/15.7 — runtime component now imports the split
        # `browser:webgpu/gpu@0.8.0` + `browser:webgpu/types@0.8.0`
        # interfaces (retired `host:webgpu/webgpu@0.1.0`). The wac plug
        # is import-name-agnostic — browser:webgpu passes through
        # unsatisfied and lands as an outstanding import on
        # `inflect.runtime.tvm-webgpu.wasm`, where the JS-side satisfier
        # at web/src/runtime/webgpu-host-impl.js supplies the 23-method
        # Gpu group + 11 companion resource groups.
        INFLECT_COMPOSED="$TARGET/inflect.composed.tvm-webgpu.wasm"
        TVM_RT_VARIANT="$TARGET/tvm-runtime-component-vits-webgpu.wasm"
        BUILD_SCRIPT="crates/tvm-runtime-component/scripts/build-vits-variant-webgpu.sh"
    elif [ "$PROVIDER" = "tvm-webgpu-full" ]; then
        # M14 sub-task 14.10 follow-on — full-WebGPU variant (both
        # encoder AND decoder on WebGPU). Same shape as the hybrid
        # case above: same composed-input component; only the plugged
        # runtime component differs. The full variant links the same
        # `libtvm-rt-accelerator-webgpu.a` behind
        # `TVM_ENABLE_WEBGPU=1` + a `cfg(webgpu_full)` gate that
        # routes both `enc_` and `dec_` sessions to
        # `[webgpu, cpu]` device lists (see
        # crates/tvm-runtime-component/scripts/build-vits-variant-webgpu-full.sh
        # + the M14.6d/6f fork-side unblock chain that made
        # encoder-on-WebGPU viable at VITS scale).
        #
        # M15.5/15.6/15.7 — same browser:webgpu@0.8.0 import shape as
        # the hybrid variant; see the note above.
        INFLECT_COMPOSED="$TARGET/inflect.composed.tvm-webgpu-full.wasm"
        TVM_RT_VARIANT="$TARGET/tvm-runtime-component-vits-webgpu-full.wasm"
        BUILD_SCRIPT="crates/tvm-runtime-component/scripts/build-vits-variant-webgpu-full.sh"
    else
        INFLECT_COMPOSED="$TARGET/inflect.composed.tvm-wasm.wasm"
        # M13.7 Phase 2: the variant now packages both encoder + decoder in
        # one wasm (see crates/tvm-runtime-component/scripts/build-vits-variant.sh).
        # Dropped the -vits-encoder suffix because the variant is no longer
        # single-model.
        TVM_RT_VARIANT="$TARGET/tvm-runtime-component-vits.wasm"
        BUILD_SCRIPT="crates/tvm-runtime-component/scripts/build-vits-variant.sh"
    fi

    if [ ! -f "$INFLECT_COMPOSED_INPUT" ]; then
        echo "error: $INFLECT_COMPOSED_INPUT missing — run \`bash scripts/compose.sh inflect-tvm\` first." >&2
        exit 1
    fi
    if [ ! -f "$TVM_RT_VARIANT" ]; then
        echo "error: $TVM_RT_VARIANT missing — run \`bash $BUILD_SCRIPT\`" >&2
        if [ "$PROVIDER" = "tvm-webgpu-full" ]; then
            echo "       (the VITS TVM full-WebGPU encoder + decoder variant; M14.10 follow-on)." >&2
        elif [ "$PROVIDER" = "tvm-webgpu" ]; then
            echo "       (the VITS TVM hybrid CPU-encoder + WebGPU-decoder variant; M14.8)." >&2
        else
            echo "       (the VITS TVM wasm runtime dual-model variant; M13.7 Phase 1)." >&2
        fi
        exit 1
    fi

    # plan-v1 compose (task #1164 Category B) — inflect.tvm + TVM rt variant
    # shellcheck source=./lib/plan-compose.sh
    . "$(dirname "$0")/lib/plan-compose.sh"
    plan_compose_pair \
        --package "cognition:tvm-provider-${PROVIDER}@0.1.0" \
        --smoke "$INFLECT_COMPOSED_INPUT" \
        --plug tvm-rt="$TVM_RT_VARIANT" \
        --output "$INFLECT_COMPOSED"
    echo "    wrote $INFLECT_COMPOSED ($(du -h "$INFLECT_COMPOSED" | cut -f1))"
else
    INFLECT_COMPOSED="$TARGET/inflect.composed.wasm"
fi
if [ ! -f "$INFLECT_COMPOSED" ]; then
    echo "error: $INFLECT_COMPOSED missing — run scripts/compose.sh first." >&2
    exit 1
fi

mkdir -p "$TARGET"
WASI_STACK="$TARGET/wasi_stack.wasm"
# When any non-ORT provider is set (tvm-wasm, tvm-webgpu,
# tvm-webgpu-full, wasi-nn-tvm-webgpu, wasi-nn-tvm-webgpu-full), the
# wasi-shim and transpiled outputs take variant-named siblings so the
# ORT-lane artifacts stay intact and all variants can coexist on disk
# (mirrors the ORT/TVM split in scripts/compose.sh).
case "$PROVIDER" in
    wasi-nn-litert-static-cpu)
        INFLECT_ADOPT="$TARGET/wasi-nn-litert-smoke-static-cpu.runtime.wasm"
        INFLECT_ADOPT_TRANSPILED="$TARGET/wasi-nn-litert-smoke-static-cpu.runtime.transpiled.wasm"
        ;;
    wasi-nn-image-classify-litert)
        INFLECT_ADOPT="$TARGET/wasi-nn-image-classify-litert.runtime.wasm"
        INFLECT_ADOPT_TRANSPILED="$TARGET/wasi-nn-image-classify-litert.runtime.transpiled.wasm"
        ;;
    wasi-nn-ort-webgpu)
        INFLECT_ADOPT="$TARGET/inflect.runtime.wasi-nn-ort-webgpu.wasm"
        INFLECT_ADOPT_TRANSPILED="$TARGET/inflect.runtime.wasi-nn-ort-webgpu.transpiled.wasm"
        ;;
    wasi-nn-tvm-webgpu-full)
        INFLECT_ADOPT="$TARGET/inflect.runtime.wasi-nn-tvm-webgpu-full.wasm"
        INFLECT_ADOPT_TRANSPILED="$TARGET/inflect.runtime.wasi-nn-tvm-webgpu-full.transpiled.wasm"
        ;;
    wasi-nn-tvm-webgpu)
        INFLECT_ADOPT="$TARGET/inflect.runtime.wasi-nn-tvm-webgpu.wasm"
        INFLECT_ADOPT_TRANSPILED="$TARGET/inflect.runtime.wasi-nn-tvm-webgpu.transpiled.wasm"
        ;;
    tvm-webgpu-full)
        INFLECT_ADOPT="$TARGET/inflect.runtime.tvm-webgpu-full.wasm"
        INFLECT_ADOPT_TRANSPILED="$TARGET/inflect.runtime.tvm-webgpu-full.transpiled.wasm"
        ;;
    tvm-webgpu)
        INFLECT_ADOPT="$TARGET/inflect.runtime.tvm-webgpu.wasm"
        INFLECT_ADOPT_TRANSPILED="$TARGET/inflect.runtime.tvm-webgpu.transpiled.wasm"
        ;;
    tvm-wasm)
        INFLECT_ADOPT="$TARGET/inflect.runtime.tvm-wasm.wasm"
        INFLECT_ADOPT_TRANSPILED="$TARGET/inflect.runtime.tvm-wasm.transpiled.wasm"
        ;;
    *)
        INFLECT_ADOPT="$TARGET/inflect.runtime.wasm"
        INFLECT_ADOPT_TRANSPILED="$TARGET/inflect.runtime.transpiled.wasm"
        ;;
esac

# `--stop-after=compose` — produce only the provider-side wac-plug
# composed artifact ($INFLECT_COMPOSED) and stop before the shared
# adopt-mode pipeline (wasi-stack plug, wasmcm-transpile, publish).
# Consumers verifying the compose seam (M17 §7.1 style) use this
# without needing the wasi-rs + wasmcm-transpile toolchain on the
# machine.  Everything above this point (per-provider wac plug)
# already ran; skip everything below.
if [ "$STOP_AFTER" = "compose" ]; then
    echo "==> --stop-after=compose: provider-side wac-plug artifact ready at $INFLECT_COMPOSED"
    exit 0
fi

# 1. Compose the wasi-rs shim stack via wasmos-compose (task #1164
#    Category B). Cross-wired shape — plan_compose_wasi_stack drives
#    the pre-authored scripts/plan-composition/wasi-stack/ source
#    through cognitionc plan + submit-plan.
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
echo "==> wasmos-compose (wasi-stack: io + cli + clocks + random + filesystem)"
plan_compose_wasi_stack \
    --io         "$WASI_P2_IO" \
    --cli        "$WASI_P2_CLI" \
    --clocks     "$WASI_P2_CLOCKS" \
    --random     "$WASI_P2_RANDOM" \
    --filesystem "$WASI_P2_FILESYSTEM" \
    --output     "$WASI_STACK"
echo "    wrote $WASI_STACK ($(du -h "$WASI_STACK" | cut -f1))"

# Sanity: the stack must import exactly wasip2:host/primitives.
STACK_IMPORTS=$(wasm-tools component wit "$WASI_STACK" | grep -E "^  import" || true)
STACK_IMPORT_COUNT=$(printf '%s\n' "$STACK_IMPORTS" | grep -c "^" || true)
if [ "$STACK_IMPORT_COUNT" -ne 1 ] || ! printf '%s' "$STACK_IMPORTS" | grep -q "wasip2:host/primitives"; then
    echo "error: wasi_stack.wasm has unexpected imports:" >&2
    printf '%s\n' "$STACK_IMPORTS" >&2
    exit 1
fi

# 2. plan-v1: inflect + wasi-stack [+ terminal-null-shim for ORT]
#    in one submit-plan. Tasks #1171/#1172 handle version skew +
#    plug↔plug closure.
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
# The wasi-nn-image-classify-litert provider skips the wasi-stack
# plug because its INFLECT_COMPOSED includes cognition-model-component,
# whose WIT embeds wasi:http/types with an input-stream ResourceId
# that diverges from wasi_stack's wasi:io/streams. wac-graph rejects
# the resulting type-identity mismatch at encode. The bench harness
# for this row satisfies the un-plugged wasi:* via speech.js's
# `wasiTrapUnpluggedImports: true` (task #1169 pattern).
if [ "$PROVIDER" = "wasi-nn-image-classify-litert" ]; then
    cp -f "$INFLECT_COMPOSED" "$INFLECT_ADOPT"
    echo "    (skipping wasi-stack plug — see #1169; copy composed → adopt)"
    echo "    wrote $INFLECT_ADOPT ($(du -h "$INFLECT_ADOPT" | cut -f1))"
else
    _plan_plugs=(--plug wasi-stack="$WASI_STACK")
    if [ "$PROVIDER" = "wasi-nn-ort-webgpu" ]; then
        # terminal-null-shim was migrated off `cargo component build`
        # — see `[[cargo-component-migration-recipe]]`.
        componentize_crate terminal-null-shim
        TERMINAL_SHIM="$TARGET/terminal_null_shim.wasm"
        if [ ! -f "$TERMINAL_SHIM" ]; then
            echo "error: terminal-null-shim wasm missing: $TERMINAL_SHIM" >&2
            exit 1
        fi
        _plan_plugs+=(--plug terminal-null="$TERMINAL_SHIM")
    fi
    plan_compose_pair \
        --package "cognition:inflect-runtime-${PROVIDER:-default}@0.1.0" \
        --smoke "$INFLECT_COMPOSED" \
        "${_plan_plugs[@]}" \
        --output "$INFLECT_ADOPT"
    echo "    wrote $INFLECT_ADOPT ($(du -h "$INFLECT_ADOPT" | cut -f1))"
fi

# 2b. For the wasi-nn-ort-webgpu provider: additionally plug the
#     terminal-null-shim to close the wasi:cli/terminal-*@0.2.6 hole.
#
# The upstream ORT-wasm producer component was built against wasi:cli
# @0.2.6, so its transitive imports include five `wasi:cli/terminal-*
# @0.2.6` interfaces. `wasi_stack.wasm` only exports non-terminal wasi
# surfaces (see scripts/plan-composition/wasi-stack/pipeline.wac), so those imports remain open
# after step 2. The Node harness's `wasmcm_instantiate_with_imports_v2`
# matches interface-name+version exactly and would fail with
# `component-level import 'wasi:cli/terminal-input@0.2.6' was not
# satisfied by the caller` (same class as the browser:webgpu/types@0.8.0
# error documented in web/src/runtime/speech.js line 1207-1211).
#
# `crates/terminal-null-shim/` exports the five terminal-* interfaces
# at @0.2.3; `wac plug`'s semver-satisfy bridges the @0.2.3 exports
# onto the @0.2.6 imports (same mechanism that resolves stdin/exit/io
# @0.2.6 imports via wasi_stack.wasm's @0.2.3 exports).
#
# Origin: docs/thirty-second-gap-investigation.md §10.7.1 (Blocker 2).
# terminal-null-shim is now folded into the plan-v1 compose above
# (via _plan_plugs), so no post-plug pass is needed. Kept the ORT
# branch's rationale note here for future maintainers: the upstream
# ORT-wasm producer imports wasi:cli/terminal-*@0.2.6, wasi_stack
# only exports at 0.2.3, and cognitionc's version tolerance (task
# #1171) bridges the two through the plug↔plug pass (task #1172).

# Sanity: what's left should be:
#   * wasip2:host/primitives@0.1.0 (the ADR leaf-op boundary the JS-side
#     runtime-guest satisfies natively);
#   * the wasi:cli/terminal-* interfaces the wasi-rs shims do not cover
#     (browser terminals are always None, so the JS-side registers each
#     as a 1-func provider that returns option::none) — EXCEPT for the
#     wasi-nn-ort-webgpu provider, where step 2b above has already
#     closed the terminal-*@0.2.6 hole via the terminal-null-shim;
#   * for the ORT provider: host:onnx-runtime/runtime@0.1.0;
#   * for the tvm-webgpu / tvm-webgpu-full providers:
#     browser:webgpu/gpu@0.8.0 + browser:webgpu/types@0.8.0 (satisfied
#     JS-side by web/src/runtime/webgpu-host-impl.js);
#   * for the wasi-nn-tvm-webgpu{,--full} providers: same browser:webgpu
#     surface as above, plus wasi:nn/* EXPORTS at the outermost boundary
#     (the composed artifact IS a wasi:nn provider — a wasi:nn CONSUMER
#     wac-plugs into it at M16.9 to close the loop).
# If any OTHER wasi:* remains, flag it — the shim stack should have
# covered it.
echo
echo "==> inflect.runtime.wasm remaining imports:"
wasm-tools component wit "$INFLECT_ADOPT" | grep -E "^  import" || true

echo
echo "==> checking for unexpected wasi:* imports (should only be terminal-*):"
UNEXPECTED=$(wasm-tools component wit "$INFLECT_ADOPT" | grep -E "^  import wasi:" | grep -v "terminal-" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "warning: unexpected wasi:* imports remain — the wasi-rs stack should have covered these:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
fi

# 3. wasmcm-transpile the composed artifact.
echo
echo "==> wasmcm-transpile inflect.runtime.wasm -> inflect.runtime.transpiled.wasm"
"$WASMCM_TRANSPILE" \
    "$INFLECT_ADOPT" \
    "$INFLECT_ADOPT_TRANSPILED" \
    --runtime-guest "$RUNTIME_GUEST_RAW"
echo "    wrote $INFLECT_ADOPT_TRANSPILED ($(du -h "$INFLECT_ADOPT_TRANSPILED" | cut -f1))"

# 4. Publish the fully-shimmed transpiled artifact under web/public/runtime/
#    so web/test/adopt-tvm-wasm.test.mjs (M13.7) can load it — same shape
#    as `npm run runtime:copy-assets` does for the ORT lane. The ORT lane's
#    adopt asset copy stays with the npm task (see
#    web/scripts/copy-runtime-assets.mjs) so both variants coexist on disk.
if [ "$PROVIDER" != "ort" ]; then
    PUBLIC_RUNTIME="web/public/runtime"
    mkdir -p "$PUBLIC_RUNTIME"
    # Pre-shim composed artifact — reference only, for wasm-tools objdump
    # and diagnostic paths that predate the wasi-shim stack.
    COMPOSED_BASENAME="$(basename "$INFLECT_COMPOSED")"
    ADOPT_BASENAME="$(basename "$INFLECT_ADOPT")"
    ADOPT_TRANSPILED_BASENAME="$(basename "$INFLECT_ADOPT_TRANSPILED")"
    cp -f "$INFLECT_COMPOSED" "$PUBLIC_RUNTIME/$COMPOSED_BASENAME"
    # Fully-shimmed wac-composed artifact — this is what speech.js's
    # `parseComponent` consumes (it expects a wasm component preamble,
    # not the wasmcm-transpiled raw wasm module). Mirrors the ORT lane's
    # `inflect.runtime.wasm`; each variant test aliases
    # /runtime/inflect.runtime.wasm to its own file.
    cp -f "$INFLECT_ADOPT" "$PUBLIC_RUNTIME/$ADOPT_BASENAME"
    # Transpiled artifact — kept for wall-27-style diagnostic paths and
    # future browser-lane bench work that feeds the transpiled module
    # directly to the raw runtime-guest.
    cp -f "$INFLECT_ADOPT_TRANSPILED" "$PUBLIC_RUNTIME/$ADOPT_TRANSPILED_BASENAME"
    echo "    published $PUBLIC_RUNTIME/$COMPOSED_BASENAME ($(du -h "$PUBLIC_RUNTIME/$COMPOSED_BASENAME" | cut -f1))"
    echo "    published $PUBLIC_RUNTIME/$ADOPT_BASENAME ($(du -h "$PUBLIC_RUNTIME/$ADOPT_BASENAME" | cut -f1))"
    echo "    published $PUBLIC_RUNTIME/$ADOPT_TRANSPILED_BASENAME ($(du -h "$PUBLIC_RUNTIME/$ADOPT_TRANSPILED_BASENAME" | cut -f1))"

    # Per-provider pin manifest — records cognition + wit-js-bindgen +
    # wasm-cm + ORT-wasm SHAs so a future rollback recovers the exact
    # multi-repo state that produced this artifact. See
    # docs/option-e-multi-repo-baseline.md §4 for why the wit-js-
    # bindgen-only re-pin commits were insufficient.
    # shellcheck source=./lib/runtime-pin-manifest.sh
    . "$(dirname "$0")/lib/runtime-pin-manifest.sh"
    PIN_MANIFEST_PATH="$PUBLIC_RUNTIME/${ADOPT_BASENAME%.wasm}.pin.json" \
        PIN_MANIFEST_ARTIFACT="$PUBLIC_RUNTIME/$ADOPT_BASENAME" \
        write_pin_manifest
fi

echo
echo "done."
