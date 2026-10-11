// web/src/decision/xet-fetch.js — HuggingFace-via-Xet
// weight fetch for the Cognition Decision Models capability.
//
// The Phase-2 CandidateLogitsStrategy needs a base LLM
// whose logits it can score candidates against.  Until
// Open-Jev's native head lands (Phase 3), a small GGUF-
// backed instruct model gives the composed decision-guest
// a real backend.
//
// This module wires `xet-model-fetch` up for one preset —
// SmolLM2-135M-Instruct — and exposes a `fetchDecisionBase`
// helper that panels can call.  Additional presets slot in
// against `PRESETS`.
//
// Design memo: docs/spec/cognition-decision.md §6 (browser
// / WebGPU landing) + memory `web_adopt_xet_cache_live`
// (adopt-lane xet-model-fetch pattern established
// 2026-09-03 for embed / e5 / gliner).

import { fetchModelViaXet, probeModelInCache } from '../runtime/xet-model-fetch.js';

/**
 * Known base-LLM presets for the composed decision guest.
 * Every preset is a GGUF-backed instruct model small
 * enough to warm-cache in OPFS on typical browsers (< 200
 * MB after Q8 quantization).  A future Open-Jev preset
 * lands under `open-jev/*` when the weights ship.
 */
export const PRESETS = Object.freeze({
    'smollm2-135m-instruct': {
        modelRef: {
            namespace: 'HuggingFaceTB',
            name: 'SmolLM2-135M-Instruct-GGUF',
            revision: 'main',
        },
        repo: 'HuggingFaceTB/SmolLM2-135M-Instruct-GGUF',
        revision: 'main',
        artifacts: [
            { runtime: 'gguf', path: 'smollm2-135m-instruct-q8_0.gguf' },
        ],
        cacheNamespace: 'cognition-decision-smollm2-135m',
    },
    'qwen2.5-0.5b-instruct': {
        modelRef: {
            namespace: 'Qwen',
            name: 'Qwen2.5-0.5B-Instruct-GGUF',
            revision: 'main',
        },
        repo: 'Qwen/Qwen2.5-0.5B-Instruct-GGUF',
        revision: 'main',
        artifacts: [
            { runtime: 'gguf', path: 'qwen2.5-0.5b-instruct-q8_0.gguf' },
        ],
        cacheNamespace: 'cognition-decision-qwen25-05b',
    },
});

/**
 * Fetch a preset base LLM via the workspace-shared Xet
 * cache.  Warm reloads read from OPFS by sha256 digest and
 * skip network entirely — see [`xet-model-fetch.js`] for
 * the flow.
 *
 * @param {keyof typeof PRESETS} preset
 * @param {{ onProgress?: (event: {phase: string, path?: string}) => void }} [options]
 * @returns {Promise<{ bytes: Uint8Array, digest: string, preset: object }>}
 */
export async function fetchDecisionBase(preset, options = {}) {
    const spec = PRESETS[preset];
    if (!spec) {
        throw new Error(
            `unknown decision-base preset ${JSON.stringify(preset)} — ` +
                `known: ${Object.keys(PRESETS).join(', ')}`,
        );
    }
    const { bytesByRuntime, digestByRuntime } = await fetchModelViaXet({
        namespace: spec.cacheNamespace,
        modelRef: spec.modelRef,
        repo: spec.repo,
        revision: spec.revision,
        artifacts: spec.artifacts,
        onProgress: options.onProgress,
    });
    // Every preset above uses `runtime: 'gguf'` as its sole
    // artifact; a multi-file preset (e.g. tokenizer + gguf)
    // would return the full runtime map instead.
    const bytes = bytesByRuntime.gguf;
    const digest = digestByRuntime.gguf;
    if (!bytes) {
        throw new Error(
            `preset ${preset} did not yield a gguf artifact — ` +
                `runtimes=${Object.keys(bytesByRuntime).join(', ')}`,
        );
    }
    return { bytes, digest, preset: spec };
}

/**
 * Cheap cache probe — returns `true` if the preset's GGUF
 * bytes are already in OPFS at their expected digest, so a
 * panel can distinguish "download button" from "load
 * button" before offering a control.
 *
 * @param {keyof typeof PRESETS} preset
 * @returns {Promise<boolean>}
 */
export async function isDecisionBaseCached(preset) {
    const spec = PRESETS[preset];
    if (!spec) return false;
    // probeModelInCache returns `null` on any miss (metadata
    // gap, digest not in OPFS) and the fetch bundle on a full
    // cache hit — so `!= null` is the boolean the caller wants.
    const probe = await probeModelInCache({
        namespace: spec.cacheNamespace,
        repo: spec.repo,
        revision: spec.revision,
        artifacts: spec.artifacts,
    });
    return probe != null;
}
