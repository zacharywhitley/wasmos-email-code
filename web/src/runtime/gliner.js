// GLiNER driver — thin delegator to the unified cognition facade.
//
// Preserves the panel-visible API (provideModelBytes + getGlinerService)
// so GlinerRuntimePanel.jsx didn't need to change.  The composed WIT
// artifact (gliner.wit-composed.wasm) drives the pipeline through
// wit-js-bindgen-generated bindings — the retired adopt-wasm chain
// (gliner-common.js + wasi-fs-impl + hand-rolled routers) is gone.

import { createNer } from './cognition.js';

const MODEL_NAME = 'gliner_medium-v2.1';

let _nerPromise = null;
const _pending = { onnxBytes: null, tokenizerBytes: null };

export async function provideModelBytes(name, { onnxBytes, tokenizerBytes }) {
    if (name !== MODEL_NAME) {
        throw new Error(`gliner: this driver only handles '${MODEL_NAME}', got '${name}'.`);
    }
    _pending.onnxBytes = onnxBytes;
    _pending.tokenizerBytes = tokenizerBytes;
    _nerPromise = null;
}

export async function getGlinerService() {
    return {
        async predictEntities(text, labels, threshold) {
            if (!_nerPromise) {
                if (!_pending.onnxBytes) {
                    throw new Error('gliner: call provideModelBytes() before predictEntities');
                }
                _nerPromise = createNer({
                    onnxBytes: _pending.onnxBytes,
                    tokenizerBytes: _pending.tokenizerBytes,
                });
            }
            const ner = await _nerPromise;
            return ner.predictEntities(text, labels, threshold);
        },
    };
}
