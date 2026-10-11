// Legacy entry — delegates to the unified cognition facade.
import { createDetector } from './cognition.js';

let _factory = null;

export async function getDetectService() {
    if (_factory) return _factory;
    const state = { onnxBytes: null, labelsBytes: null };
    let _detectorPromise = null;
    _factory = {
        async configure({ onnxBytes, labelsBytes }) {
            state.onnxBytes = onnxBytes;
            state.labelsBytes = labelsBytes;
            _detectorPromise = null;
        },
        async detect({ imageBytes, imageFormat, options }) {
            if (!_detectorPromise) {
                if (!state.onnxBytes || !state.labelsBytes) {
                    throw new Error('detect: call configure({onnxBytes, labelsBytes}) first');
                }
                _detectorPromise = createDetector(state);
            }
            const detector = await _detectorPromise;
            return detector.detect(imageBytes, imageFormat, options);
        },
    };
    return _factory;
}
