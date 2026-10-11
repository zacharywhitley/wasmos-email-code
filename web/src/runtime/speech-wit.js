// Legacy entry — delegates to the unified cognition facade.
import { createSpeech } from './cognition.js';

let _factory = null;

export async function getSpeechWitService() {
    if (_factory) return _factory;
    let _speechPromise = null;
    let _opts = {};
    _factory = {
        async configure({ preopens } = {}) {
            _opts = { preopens };
            _speechPromise = null;
        },
        async synth(text, options) {
            if (!_speechPromise) _speechPromise = createSpeech(_opts);
            try {
                const speech = await _speechPromise;
                return await speech.synth(text, options);
            } catch (e) {
                _speechPromise = null; // let retry rebuild the composition
                throw e;
            }
        },
    };
    return _factory;
}
