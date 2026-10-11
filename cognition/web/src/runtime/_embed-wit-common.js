// Legacy factory used by embed-{e5,nomic,minilm}-wit.js — delegates
// to createEmbedder() in the unified cognition facade.

import { createEmbedder } from './cognition.js';

export function makeEmbedWitService(model) {
    let _factory = null;
    return async function getService() {
        if (_factory) return _factory;
        const state = { onnxBytes: null, tokenizerBytes: null };
        let _embedderPromise = null;
        _factory = {
            async configure({ onnxBytes, tokenizerBytes }) {
                state.onnxBytes = onnxBytes;
                state.tokenizerBytes = tokenizerBytes;
                _embedderPromise = null;
            },
            async embed(text, task, targetDim) {
                if (!_embedderPromise) {
                    if (!state.onnxBytes) {
                        throw new Error(`embed-${model}: call configure() before embed()`);
                    }
                    _embedderPromise = createEmbedder({ model, ...state });
                }
                const embedder = await _embedderPromise;
                return embedder.embed(text, task, targetDim);
            },
        };
        return _factory;
    };
}
