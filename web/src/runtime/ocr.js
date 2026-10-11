// Legacy entry — delegates to the unified cognition facade.
import { createOcr } from './cognition.js';

let _factory = null;

export async function getOcrService() {
    if (_factory) return _factory;
    const state = { modelBytes: null };
    let _ocrPromise = null;
    _factory = {
        async configure({ modelBytes }) {
            state.modelBytes = modelBytes;
            _ocrPromise = null;
        },
        async ocr() {
            if (!_ocrPromise) {
                _ocrPromise = createOcr({ modelBytes: state.modelBytes });
            }
            const svc = await _ocrPromise;
            return svc.ocr();
        },
    };
    return _factory;
}
