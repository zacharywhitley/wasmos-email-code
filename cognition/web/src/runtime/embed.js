// Nomic embed driver — thin delegator to the unified cognition facade.
//
// Preserves provideModelBytes + getEmbedService so EmbedRuntimePanel.jsx
// didn't need to change.  The underlying path is now the composed WIT
// artifact (embed-nomic.wit-composed.wasm) driven through
// wit-js-bindgen-generated bindings.
//
// enableArtifactServiceMode() is retained as a no-op shim — the Wit
// path doesn't need the toggle (the composed artifact already uses
// the artifact-service import where it needs it).

import { createEmbedder } from './cognition.js';

const MODEL_NAME = 'nomic-embed-text-v1.5';

let _embedderPromise = null;
const _pending = { onnxBytes: null, tokenizerBytes: null };

export function enableArtifactServiceMode() {}

export async function provideModelBytes(name, { onnxBytes, tokenizerBytes }) {
    if (name !== MODEL_NAME) {
        throw new Error(
            `embed: this driver only handles '${MODEL_NAME}', got '${name}'. `
            + `Use ./embed-e5.js for e5-small-v2.`,
        );
    }
    _pending.onnxBytes = onnxBytes;
    _pending.tokenizerBytes = tokenizerBytes;
    _embedderPromise = null;
}

export async function getEmbedService() {
    return {
        async embed(text, task, targetDim) {
            if (!_embedderPromise) {
                if (!_pending.onnxBytes) {
                    throw new Error('embed: call provideModelBytes() before embed()');
                }
                _embedderPromise = createEmbedder({
                    model: 'nomic',
                    onnxBytes: _pending.onnxBytes,
                    tokenizerBytes: _pending.tokenizerBytes,
                });
            }
            try {
                const embedder = await _embedderPromise;
                return await embedder.embed(text, task, targetDim);
            } catch (e) {
                _embedderPromise = null;
                throw e;
            }
        },
    };
}
