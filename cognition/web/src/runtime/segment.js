// Legacy entry — delegates to the unified cognition facade.
import { createSegmenter } from './cognition.js';

let _factory = null;

export async function getSegmentService() {
    if (_factory) return _factory;
    const state = { modelBytes: null };
    let _segmenterPromise = null;
    _factory = {
        async configure({ modelBytes }) {
            state.modelBytes = modelBytes;
            _segmenterPromise = null;
        },
        async segment(args = {}) {
            if (!_segmenterPromise) {
                _segmenterPromise = createSegmenter({ modelBytes: state.modelBytes });
            }
            const segmenter = await _segmenterPromise;
            return segmenter.segment(args.imageBytes, args.imageFormat, args.options);
        },
    };
    return _factory;
}
