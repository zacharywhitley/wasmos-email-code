// Legacy entry — delegates to the unified cognition facade.
import { createClassifier } from './cognition.js';

let _factory = null;

export async function getClassifyWitService() {
    if (_factory) return _factory;
    let _classifierPromise = null;
    _factory = {
        async classify(imagePath, modelPath) {
            if (!_classifierPromise) _classifierPromise = createClassifier();
            const classifier = await _classifierPromise;
            return classifier.classify(imagePath, modelPath);
        },
    };
    return _factory;
}
