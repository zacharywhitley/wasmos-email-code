// Legacy entry — delegates to the unified cognition facade.
// Prefer `import { cognition } from './cognition.js'; await cognition.ner(...)`.

import { createNer } from './cognition.js';

let _factory = null;

export async function getGlinerWitService() {
    if (!_factory) {
        const state = { onnxBytes: null, tokenizerBytes: null };
        let _nerPromise = null;
        _factory = {
            async configure({ onnxBytes, tokenizerBytes }) {
                state.onnxBytes = onnxBytes;
                state.tokenizerBytes = tokenizerBytes;
                _nerPromise = null;
            },
            async predictEntities(text, labels, threshold) {
                if (!_nerPromise) {
                    if (!state.onnxBytes) {
                        throw new Error('gliner-wit: call configure() before predictEntities');
                    }
                    _nerPromise = createNer(state);
                }
                const ner = await _nerPromise;
                return ner.predictEntities(text, labels, threshold);
            },
        };
    }
    return _factory;
}
