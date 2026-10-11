// e5 embed driver — thin delegator to the unified cognition facade.
//
// Preserves provideModelBytes + getEmbedE5Service so
// EmbedE5RuntimePanel.jsx didn't need to change.  The underlying path
// is now the composed WIT artifact (embed-e5.wit-composed.wasm) driven
// through wit-js-bindgen-generated bindings.

import { createEmbedder } from './cognition.js';

const MODEL_NAME = 'e5-small-v2';

let _embedderPromise = null;
const _pending = { onnxBytes: null, tokenizerBytes: null };

export async function provideModelBytes(name, { onnxBytes, tokenizerBytes }) {
    if (name !== MODEL_NAME) {
        throw new Error(
            `embed-e5: this driver only handles '${MODEL_NAME}', got '${name}'. `
            + `Use ./embed.js for nomic-embed-text-v1.5.`,
        );
    }
    _pending.onnxBytes = onnxBytes;
    _pending.tokenizerBytes = tokenizerBytes;
    _embedderPromise = null;
}

export async function getEmbedE5Service() {
    return {
        async embed(text, task, targetDim) {
            if (!_embedderPromise) {
                if (!_pending.onnxBytes) {
                    throw new Error('embed-e5: call provideModelBytes() before embed()');
                }
                _embedderPromise = createEmbedder({
                    model: 'e5',
                    onnxBytes: _pending.onnxBytes,
                    tokenizerBytes: _pending.tokenizerBytes,
                });
            }
            const embedder = await _embedderPromise;
            return embedder.embed(text, task, targetDim);
        },
    };
}
