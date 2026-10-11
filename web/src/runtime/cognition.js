// Unified ergonomic facade over the wit-js-bindgen output.
//
// Each capability (ner, embed, detect, segment, ocr, speech, classify)
// boots the composed WIT artifact + binds the generated runtime-guest
// module.  Call-sites use the typed JS API below; the plumbing stays
// in _bindgen-shared.js + generated/*.runtime-guest.mjs.
//
//   import { cognition } from './runtime/cognition.js';
//
//   const ner      = await cognition.ner({ onnxBytes, tokenizerBytes });
//   const spans    = await ner.predictEntities(text, labels, { threshold: 0.5 });
//
//   const embed    = await cognition.embed({ model: 'e5', onnxBytes, tokenizerBytes });
//   const vec      = await embed.embed(text, 'document');
//
//   const detect   = await cognition.detect({ onnxBytes, labelsBytes });
//   const dets     = await detect.detect(imageBytes, 'png', { confidenceThreshold: 0.3 });
//
//   const speech   = await cognition.speech();
//   const audio    = await speech.synth('hello world');
//
// All factories share the same seams:
//   * bootRuntimeGuestFromUrl(RUNTIME_GUEST_URL)
//   * registerHostProviders(driver, impls)
//   * driver.parseComponent + instantiateWithImports
//   * bindRuntimeGuest(driver, handle)

import { bootRuntimeGuestFromUrl } from '@tegmentum/wasmos-browser';
import { warmupSession } from './onnx-runtime-impl.js';
import {
    makeOnnxImpls,
    makeLiteRtImpls,
    makeBrowserPrimitivesImpls,
    makeArtifactServiceImpls,
    makeOpfsImpls,
    makeMemoryOpfsImpls,
} from './_bindgen-shared.js';
import { fetchModelViaXet, probeModelInCache } from './xet-model-fetch.js';
import { createBrowserImpls } from './wasmos-image-browser-impl.js';
import { metrics } from './metrics.js';

import * as glinerBindings from './generated/gliner.runtime-guest.mjs';
import * as embedE5Bindings from './generated/embed-e5.runtime-guest.mjs';
import * as embedNomicBindings from './generated/embed-nomic.runtime-guest.mjs';
import * as embedMinilmBindings from './generated/embed-minilm.runtime-guest.mjs';
import * as detectBindings from './generated/detect.runtime-guest.mjs';
import * as segmentBindings from './generated/segment.runtime-guest.mjs';
import * as ocrBindings from './generated/ocr.runtime-guest.mjs';
import * as speechBindings from './generated/speech.runtime-guest.mjs';
import * as classifyBindings from './generated/classify.runtime-guest.mjs';
import * as imageClassifyVitBindings from './generated/image-classify-vit.runtime-guest.mjs';
import * as transcribeWhisperBindings from './generated/transcribe-whisper.runtime-guest.mjs';
import * as generateSmolLmBindings from './generated/generate-smollm.runtime-guest.mjs';
import * as generateViaMockBindings from './generated/generate-via-mock.runtime-guest.mjs';
import * as generateViaScriptedBindings from './generated/generate-via-scripted.runtime-guest.mjs';
import * as generateViaT5Bindings from './generated/generate-via-t5.runtime-guest.mjs';
import * as generateViaOpenAIRemoteBindings from './generated/generate-via-openai-remote.runtime-guest.mjs';
import * as generateViaGgmlWebgpuBindings from './generated/generate-via-ggml-webgpu.runtime-guest.mjs';
import * as needleTextBindings from './generated/needle-text.runtime-guest.mjs';
import * as depthBindings from './generated/depth.runtime-guest.mjs';
import * as phonemizeBindings from './generated/phonemize.runtime-guest.mjs';
import * as vadBindings from './generated/vad.runtime-guest.mjs';
import * as flowBindings from './generated/flow.runtime-guest.mjs';
import * as segmentSam2Bindings from './generated/segment-sam2.runtime-guest.mjs';
import * as trackSam2VideoBindings from './generated/track-sam2-video.runtime-guest.mjs';
import * as palmDetectLiteRtBindings from './generated/palm-detect-litert.runtime-guest.mjs';
import * as landmarksModelLiteRtBindings from './generated/landmarks-model-litert.runtime-guest.mjs';
import * as trackBytetrackBindings from './generated/track-bytetrack.runtime-guest.mjs';

const RUNTIME_GUEST_URL = '/runtime/wasmcm_runtime_guest.wasm';
const IMAGE_FORMATS = ['jpeg', 'png', 'webp'];
const EMBED_TASKS = ['document', 'query', 'classification', 'clustering'];
const EMBED_MODELS = {
    'e5':     { bindings: embedE5Bindings,     composedUrl: '/runtime/embed-e5.wit-composed.wasm',     modelName: 'e5-small-v2' },
    'nomic':  { bindings: embedNomicBindings,  composedUrl: '/runtime/embed-nomic.wit-composed.wasm',  modelName: 'nomic-embed-text-v1.5' },
    'minilm': { bindings: embedMinilmBindings, composedUrl: '/runtime/embed-minilm.wit-composed.wasm', modelName: 'all-MiniLM-L6-v2' },
};

function _modelPreopen(modelName, onnxBytes, tokenizerBytes) {
    return [{
        label: `/models/${modelName}`,
        files: new Map([
            ['model.onnx', onnxBytes],
            ['tokenizer.json', tokenizerBytes],
        ]),
    }];
}

async function _bootComposition({ composedUrl, bindings, impls }) {
    const boot = await bootRuntimeGuestFromUrl(RUNTIME_GUEST_URL);
    const driver = boot.driver;

    // Name-keyed dispatch (bytecodealliance/wasm-tools#2618).  The
    // generator's _positional fallback walks the WIT declaration order,
    // but the composed binary's import order can differ — e.g.
    // speech.wit-composed's opfs imports are shuffled by wasi_browser_fs's
    // consumption order.  Resolver is lazy: it fires on first dispatch,
    // after instantiateWithImports has set the handle.
    let _instanceHandle = null;
    let _introspect = null;
    const resolveFuncNames = (iface) => {
        if (_instanceHandle === null) return null;
        if (_introspect === null) {
            try { _introspect = driver.introspect(_instanceHandle); }
            catch { return null; }
        }
        const entry = (_introspect?.imports || []).find((e) => e.name === iface);
        return (entry && entry.functions) || null;
    };

    const providerHandles = bindings.registerHostProviders(driver, impls, { resolveFuncNames });
    const compResp = await fetch(composedUrl);
    if (!compResp.ok) throw new Error(`fetch ${composedUrl}: ${compResp.status}`);
    const compBytes = new Uint8Array(await compResp.arrayBuffer());
    const componentHandle = driver.parseComponent(compBytes);
    const imports = Object.entries(providerHandles).map(
        ([interfaceName, providerHandle]) => ({ interfaceName, providerHandle }),
    );
    const instanceHandle = await driver.instantiateWithImports(componentHandle, imports);
    _instanceHandle = instanceHandle;
    const api = bindings.bindRuntimeGuest(driver, instanceHandle);
    return { boot, api, driver, instanceHandle, composedBytes: compBytes.length };
}

function _unwrapResult(res, capability) {
    if (res.tag === 'err') {
        const errVal = res.val;
        const caseName = typeof errVal === 'string'
            ? (errVal.split(': ', 1)[0] || 'unknown')
            : (errVal?.tag ?? 'unknown');
        const message = typeof errVal === 'string'
            ? errVal.replace(/^[^:]+:\s*/, '')
            : (errVal?.val ?? '');
        const err = new Error(`${capability}-error::${caseName}: ${message}`);
        err.payload = { tag: caseName, val: message };
        throw err;
    }
    return res.val;
}

// -- ner (GLiNER) ----------------------------------------------------
export async function createNer({ onnxBytes, tokenizerBytes }) {
    if (!(onnxBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.ner: onnxBytes must be a Uint8Array');
    }
    if (!(tokenizerBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.ner: tokenizerBytes must be a Uint8Array');
    }
    await warmupSession(onnxBytes);
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['gliner'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: _modelPreopen('gliner_medium-v2.1', onnxBytes, tokenizerBytes),
        }),
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/gliner.wit-composed.wasm',
        bindings: glinerBindings,
        impls,
    });

    return {
        async predictEntities(text, labels, options) {
            if (typeof text !== 'string' || text.length === 0) {
                throw new Error('predictEntities: text must be a non-empty string');
            }
            if (!Array.isArray(labels) || labels.length === 0) {
                throw new Error('predictEntities: labels must be a non-empty string array');
            }
            const threshold = (typeof options === 'number') ? options : options?.threshold;
            const debugDump = typeof options === 'object' && options?.debugDump === true;
            const labelsCsv = labels.map((l) => String(l).trim()).filter(Boolean).join(', ');
            const requestJson = JSON.stringify({
                text,
                'labels-csv': labelsCsv,
                threshold: (threshold === undefined || threshold === null) ? null : threshold,
                ...(debugDump ? { 'debug-dump': true } : {}),
            });
            const res = await api['tegmentum:ai/ner'].predictEntities(
                requestJson,
                { tag: 'default' },
                undefined,
            );
            const flat = _unwrapResult(res, 'ner');
            if (flat.length % 4 !== 0) {
                throw new Error(`predictEntities: spans length ${flat.length} not divisible by 4`);
            }
            const spans = [];
            for (let i = 0; i < flat.length; i += 4) {
                const labelIdx = flat[i + 2] >>> 0;
                spans.push({
                    start: flat[i] >>> 0,
                    end: flat[i + 1] >>> 0,
                    label: labels[labelIdx] ?? `<idx ${labelIdx}>`,
                    score: flat[i + 3],
                });
            }
            return spans;
        },
    };
}

// -- embed (e5 / nomic / minilm) -------------------------------------
export async function createEmbedder({ model, onnxBytes, tokenizerBytes }) {
    const entry = EMBED_MODELS[model];
    if (!entry) {
        throw new TypeError(
            `cognition.embed: unknown model '${model}'; expected one of ${Object.keys(EMBED_MODELS).join(', ')}`,
        );
    }
    if (!(onnxBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.embed: onnxBytes must be a Uint8Array');
    }
    if (!(tokenizerBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.embed: tokenizerBytes must be a Uint8Array');
    }
    await warmupSession(onnxBytes);
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: [`embed-${model}`] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: _modelPreopen(entry.modelName, onnxBytes, tokenizerBytes),
        }),
    };
    const { api } = await _bootComposition({
        composedUrl: entry.composedUrl,
        bindings: entry.bindings,
        impls,
    });

    return {
        async embed(text, task = 'document', targetDim) {
            if (typeof text !== 'string') {
                throw new TypeError('embed: text must be a string');
            }
            if (!EMBED_TASKS.includes(task)) {
                throw new Error(`embed: unknown task '${task}'; expected one of ${EMBED_TASKS.join(', ')}`);
            }
            const res = await api['tegmentum:ai/embed'].embed(
                text,
                { tag: task },
                targetDim === undefined || targetDim === null ? undefined : targetDim,
            );
            const rawList = _unwrapResult(res, 'embed');
            const vector = rawList instanceof Float32Array ? rawList : Float32Array.from(rawList);
            return { vector, dim: vector.length };
        },
    };
}

// -- detect (vision — supports multiple model families) --------------
//
// The YOLOv8n lane uses `host:artifact-service` for model staging; the
// DETR / RT-DETR lanes use the wasi:filesystem path through
// wasmos:browser/opfs (same shape as segment).  The caller passes
// `composedUrl` + a `staging` flag so cognition.load's REF_REGISTRY can
// steer each ref to its own composed artifact + staging seam.
export async function createDetector({
    onnxBytes,
    labelsBytes,
    modelName = 'yolov8n',
    composedUrl = '/runtime/detect.wit-composed.wasm',
    staging = 'artifact-service', // 'artifact-service' | 'opfs'
}) {
    if (!(onnxBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.detect: onnxBytes must be a Uint8Array');
    }
    if (!(labelsBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.detect: labelsBytes must be a Uint8Array');
    }
    await warmupSession(onnxBytes);
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: [`detect-${modelName}`] }),
    };
    if (staging === 'artifact-service') {
        const prefetched = new Map();
        prefetched.set(`${modelName}/model.onnx`, onnxBytes);
        prefetched.set(`${modelName}/labels.json`, labelsBytes);
        impls['host:artifact-service/service@0.2.1'] = makeArtifactServiceImpls(prefetched);
    } else if (staging === 'opfs') {
        impls['wasmos:browser/opfs@0.1.0'] = makeMemoryOpfsImpls({
            preopens: [{
                label: `/models/${modelName}`,
                files: new Map([
                    ['model.onnx', onnxBytes],
                    ['labels.json', labelsBytes],
                ]),
            }],
        });
    }
    const { api } = await _bootComposition({
        composedUrl,
        bindings: detectBindings,
        impls,
    });

    return {
        async detect(imageBytes, imageFormat, options) {
            if (!(imageBytes instanceof Uint8Array)) {
                throw new TypeError('detect: imageBytes must be a Uint8Array');
            }
            if (!IMAGE_FORMATS.includes(imageFormat)) {
                throw new Error(`detect: imageFormat must be one of ${IMAGE_FORMATS.join(', ')}`);
            }
            const res = await api['tegmentum:ai/vision'].detect(
                { data: imageBytes, format: imageFormat },
                options,
            );
            return _unwrapResult(res, 'detect') ?? [];
        },
    };
}

// -- segment ---------------------------------------------------------
export async function createSegmenter({ modelBytes } = {}) {
    if (modelBytes && !(modelBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.segment: modelBytes must be a Uint8Array');
    }
    if (modelBytes && modelBytes.length >= 16) {
        await warmupSession(modelBytes);
    }
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['segment'] }),
    };
    // When a real modelBytes is supplied, mount it as an in-memory
    // OPFS preopen so the guest's `std::fs::read("/models/segment/
    // model.onnx")` reaches it.  Same discipline as createEmbedder /
    // createNer.  No tokenizer file (segment doesn't tokenize); the
    // _modelPreopen helper also seeds tokenizer.json but a lookup
    // miss on it just returns None through inference-provider-ort's
    // `try_read_file`.
    if (modelBytes && modelBytes.length >= 16) {
        impls['wasmos:browser/opfs@0.1.0'] = makeMemoryOpfsImpls({
            preopens: [{
                label: '/models/segment',
                files: new Map([['model.onnx', modelBytes]]),
            }],
        });
    }
    const { api, composedBytes } = await _bootComposition({
        composedUrl: '/runtime/segment.wit-composed.wasm',
        bindings: segmentBindings,
        impls,
    });

    return {
        async segment(imageBytes, imageFormat, options) {
            if (imageBytes === undefined) return { instantiated: true, composedBytes };
            if (!(imageBytes instanceof Uint8Array)) {
                throw new TypeError('segment: imageBytes must be a Uint8Array');
            }
            if (!IMAGE_FORMATS.includes(imageFormat)) {
                throw new Error(`segment: imageFormat must be one of ${IMAGE_FORMATS.join(', ')}`);
            }
            const res = await api['tegmentum:ai/segment'].segment(
                { data: imageBytes, format: imageFormat },
                options,
            );
            return _unwrapResult(res, 'segment') ?? [];
        },
    };
}

// -- ocr (CRAFT text-detect + TrOCR recognize pipeline) --------------
//
// Composed guest loads three bundles:
//   /models/craft/            — model.onnx (CRAFT text detector)
//   /models/trocr-encoder/    — model.onnx + preprocessor_config.json
//                               + generation_config.json + tokenizer.json
//   /models/trocr-decoder/    — model.onnx (autoregressive decoder)
//
// Returns a service whose detect() emits one Detection per detected
// text region, with `label` set to the recognized text and `box`
// giving the source-image bounding box.
export async function createOcr({
    craftBytes,
    trocrEncoderBytes,
    trocrDecoderBytes,
    tokenizerBytes,
    preprocessorBytes,
    generationBytes,
} = {}) {
    for (const [name, b] of [
        ['craftBytes', craftBytes],
        ['trocrEncoderBytes', trocrEncoderBytes],
        ['trocrDecoderBytes', trocrDecoderBytes],
        ['tokenizerBytes', tokenizerBytes],
    ]) {
        if (!(b instanceof Uint8Array)) {
            throw new TypeError(`cognition.ocr: ${name} must be a Uint8Array`);
        }
    }
    await warmupSession(craftBytes);
    await warmupSession(trocrEncoderBytes);
    await warmupSession(trocrDecoderBytes);

    const encoderFiles = new Map([
        ['model.onnx', trocrEncoderBytes],
        ['tokenizer.json', tokenizerBytes],
    ]);
    if (preprocessorBytes instanceof Uint8Array) {
        encoderFiles.set('preprocessor_config.json', preprocessorBytes);
    }
    if (generationBytes instanceof Uint8Array) {
        encoderFiles.set('generation_config.json', generationBytes);
    }

    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['ocr'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: [
                { label: '/models/craft',         files: new Map([['model.onnx', craftBytes]]) },
                { label: '/models/trocr-encoder', files: encoderFiles },
                { label: '/models/trocr-decoder', files: new Map([['model.onnx', trocrDecoderBytes]]) },
            ],
        }),
        'tegmentum:ai/cancel': { isCancelled: () => false },
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/ocr.wit-composed.wasm',
        bindings: ocrBindings,
        impls,
    });
    return {
        async detect(imageBytes, imageFormat = 'jpeg', options = {}) {
            if (!(imageBytes instanceof Uint8Array)) {
                throw new TypeError('ocr.detect: imageBytes must be a Uint8Array');
            }
            if (!IMAGE_FORMATS.includes(imageFormat)) {
                throw new Error(`ocr.detect: imageFormat must be one of ${IMAGE_FORMATS.join(', ')}`);
            }
            const res = await api['tegmentum:ai/vision'].detect(
                { data: imageBytes, format: imageFormat },
                options.confidenceThreshold != null || options.maxDetections != null
                    ? {
                        confidenceThreshold: options.confidenceThreshold,
                        maxDetections: options.maxDetections,
                    }
                    : undefined,
            );
            return _unwrapResult(res, 'ocr') ?? [];
        },
    };
}

// -- speech (Inflect) ------------------------------------------------
//
// `preopens` lets the panel supply OPFS directory handles the guest
// can see as wasi:filesystem preopens.  Example:
//
//     const root       = await navigator.storage.getDirectory();
//     const espeakDir  = await root.getDirectoryHandle('espeak-ng-data',  { create: true });
//     const modelDir   = await root.getDirectoryHandle('inflect-nano',    { create: true });
//     await cognition.speech({ preopens: [
//         { label: '/espeak-ng-data',       dirHandle: espeakDir, writable: true },
//         { label: '/models/inflect-nano',  dirHandle: modelDir },
//     ]});
//
// The guest reads/writes via wasi:filesystem; wasi_browser_fs.wasm
// inside the composition translates to wasmos:browser/opfs, which
// landing in makeOpfsImpls() calls real navigator.storage APIs.
export async function createSpeech({ preopens = [] } = {}) {
    const browserPrimitives = makeBrowserPrimitivesImpls({ args: ['speech'] });
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...browserPrimitives,
        'wasmos:browser/opfs@0.1.0': preopens.length > 0
            ? makeOpfsImpls({ preopens })
            : browserPrimitives['wasmos:browser/opfs@0.1.0'],
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/speech.wit-composed.wasm',
        bindings: speechBindings,
        impls,
    });
    return {
        async synth(text, options) {
            if (typeof text !== 'string') {
                throw new TypeError('synth: text must be a string');
            }
            const res = await api['tegmentum:ai/speech'].synthesize(text, options);
            return _unwrapResult(res, 'speech');
        },
    };
}

// -- flow (optical flow — RAFT) --------------------------------------
//
// flow-estimate-component reads model from /models/raft/ via wasi:fs.
// Output data is packed f32 pairs (dx, dy) per pixel, little-endian.

export async function createFlowEstimator({ modelBytes }) {
    if (!(modelBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.flow: modelBytes must be a Uint8Array');
    }
    await warmupSession(modelBytes);
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['flow'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: [{
                label: '/models/raft',
                files: new Map([['model.onnx', modelBytes]]),
            }],
        }),
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/flow.wit-composed.wasm',
        bindings: flowBindings,
        impls,
    });
    return {
        async estimate(frameA, frameAFormat, frameB, frameBFormat, { iterations } = {}) {
            if (!(frameA instanceof Uint8Array) || !(frameB instanceof Uint8Array)) {
                throw new TypeError('flow.estimate: frames must be Uint8Arrays');
            }
            if (!IMAGE_FORMATS.includes(frameAFormat) || !IMAGE_FORMATS.includes(frameBFormat)) {
                throw new Error(`flow.estimate: formats must be one of ${IMAGE_FORMATS.join(', ')}`);
            }
            const res = await api['tegmentum:ai/flow'].estimate(
                { data: frameA, format: frameAFormat },
                { data: frameB, format: frameBFormat },
                iterations !== undefined ? { iterations: iterations >>> 0 } : undefined,
            );
            if (res.tag === 'err') {
                const err = new Error(`flow-error::${res.val?.tag ?? 'unknown'}: ${res.val?.val ?? ''}`);
                err.payload = res.val;
                throw err;
            }
            return res.val;
        },
    };
}

// -- segment (SAM-2 prompt-based) -----------------------------------
//
// segment-sam2-component has encoder + decoder graphs (two-graph bundle);
// decoder runs once per prompt group with point/box prompts.  Shares
// the tegmentum:ai/segment WIT with semantic-segment but routes to a
// different composed artifact + model dir (/models/sam2/).

export async function createSam2Segmenter({ encoderBytes, decoderBytes }) {
    if (!(encoderBytes instanceof Uint8Array) || !(decoderBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.segmentSam2: encoderBytes + decoderBytes required');
    }
    await warmupSession(encoderBytes);
    await warmupSession(decoderBytes);
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['sam2'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: [{
                label: '/models/sam2',
                files: new Map([
                    ['encoder.onnx', encoderBytes],
                    ['decoder.onnx', decoderBytes],
                ]),
            }],
        }),
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/segment-sam2.wit-composed.wasm',
        bindings: segmentSam2Bindings,
        impls,
    });
    return {
        async segment(imageBytes, imageFormat, options) {
            const res = await api['tegmentum:ai/segment'].segment(
                { data: imageBytes, format: imageFormat },
                options,
            );
            return _unwrapResult(res, 'segment-sam2') ?? [];
        },
    };
}

// -- palm-detect (TFLite via wasi-nn-litert bridge) -----------------
//
// Wires palm-detect-component (consumer of wasi:nn) + wasi-nn-litert-
// component (bridge wasi:nn → host:litert-runtime) + the browser-side
// LiteRT runtime (makeLiteRtImpls over @litertjs/core).  Takes a user-
// uploaded TFLite palm detector + raw RGB pixel data; returns detected
// palm bounding boxes.
export async function createPalmDetector({ modelBytes } = {}) {
    if (!(modelBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.palmDetect: modelBytes must be a Uint8Array');
    }
    const impls = {
        'host:litert-runtime/runtime@0.1.0': makeLiteRtImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['palm-detect'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: [{
                label: '/models/palm',
                files: new Map([['model.tflite', modelBytes]]),
            }],
        }),
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/palm-detect-litert.wit-composed.wasm',
        bindings: palmDetectLiteRtBindings,
        impls,
    });
    return {
        async detect(rgbPixels, width, height) {
            if (!(rgbPixels instanceof Uint8Array)) {
                throw new TypeError('palmDetect.detect: rgbPixels must be a Uint8Array');
            }
            const res = await api['tegmentum:cognition-vision/detect'].detect({
                width,
                height,
                format: 'rgb8',
                data: rgbPixels,
            });
            return res?.detections ?? [];
        },
    };
}

// -- landmarks-model (hand-landmark 21 keypoints) -------------------
export async function createLandmarksModel({ modelBytes } = {}) {
    if (!(modelBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.landmarksModel: modelBytes must be a Uint8Array');
    }
    const impls = {
        'host:litert-runtime/runtime@0.1.0': makeLiteRtImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['landmarks-model'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: [{
                label: '/models/landmarks',
                files: new Map([['model.tflite', modelBytes]]),
            }],
        }),
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/landmarks-model-litert.wit-composed.wasm',
        bindings: landmarksModelLiteRtBindings,
        impls,
    });
    return {
        async landmarks(rgbPixels, width, height) {
            if (!(rgbPixels instanceof Uint8Array)) {
                throw new TypeError('landmarksModel.landmarks: rgbPixels must be a Uint8Array');
            }
            const res = await api['tegmentum:cognition-vision/landmarks'].landmarks({
                width, height, format: 'rgb8', data: rgbPixels,
            });
            return res?.landmarks ?? [];
        },
    };
}

// -- track-sam2-video (SAM-2 video-mode track-session) --------------
//
// Same SAM-2 encoder+decoder bundle as the segment panel, but the
// composed guest exports a resource-based track-session that pushes
// frames into an internal bbox-from-mask propagation loop (interim
// substrate — real memory-attention is a separate ONNX graph that
// upstream SAM-2 ships but no public ONNX export matches today).
export async function createSam2VideoTracker({ encoderBytes, decoderBytes, modelName = 'sam2' }) {
    if (!(encoderBytes instanceof Uint8Array) || !(decoderBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.trackSam2Video: encoderBytes + decoderBytes required');
    }
    await warmupSession(encoderBytes);
    await warmupSession(decoderBytes);
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['track-sam2-video'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: [{
                label: '/models/sam2',
                files: new Map([
                    ['encoder.onnx', encoderBytes],
                    ['decoder.onnx', decoderBytes],
                ]),
            }],
        }),
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/track-sam2-video.wit-composed.wasm',
        bindings: trackSam2VideoBindings,
        impls,
    });
    const openRes = await api['tegmentum:ai/track-session'].open(modelName);
    if (openRes.tag === 'err') {
        const err = new Error(`track-sam2-video::${openRes.val?.tag ?? 'unknown'}: ${openRes.val?.val ?? ''}`);
        err.cause = openRes.val;
        throw err;
    }
    const session = openRes.val;
    return {
        async reset() {
            await api['tegmentum:ai/track-session'].reset(session);
        },
        async push(imageBytes, imageFormat, options = {}) {
            if (!(imageBytes instanceof Uint8Array)) {
                throw new TypeError('trackSam2Video.push: imageBytes must be a Uint8Array');
            }
            const res = await api['tegmentum:ai/track-session'].push(
                session,
                { data: imageBytes, format: imageFormat },
                options,
            );
            return _unwrapResult(res, 'track-sam2-video') ?? [];
        },
    };
}

// -- track (ByteTrack) ----------------------------------------------
//
// Resource-based: `open(model: string) -> session` yields a tracker
// handle; subsequent frames go through `session.push(frame, options)`.
// Each push returns per-object {id, label, confidence, box} with
// stable IDs across frames.

export async function createTracker({ modelBytes, modelName = 'yolov8n' }) {
    if (!(modelBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.track: modelBytes must be a Uint8Array');
    }
    await warmupSession(modelBytes);
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['track'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: [{
                label: `/models/${modelName}`,
                files: new Map([['model.onnx', modelBytes]]),
            }],
        }),
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/track-bytetrack.wit-composed.wasm',
        bindings: trackBytetrackBindings,
        impls,
    });
    const openRes = await api['tegmentum:ai/track-session'].open(modelName);
    if (openRes.tag === 'err') {
        const err = new Error(`track-error::${openRes.val?.tag ?? 'unknown'}: ${openRes.val?.val ?? ''}`);
        err.payload = openRes.val;
        throw err;
    }
    const session = openRes.val;
    return {
        async push(imageBytes, imageFormat, options) {
            if (!(imageBytes instanceof Uint8Array)) {
                throw new TypeError('track.push: imageBytes must be a Uint8Array');
            }
            const res = await session.push(
                { data: imageBytes, format: imageFormat },
                options,
            );
            if (res.tag === 'err') {
                const err = new Error(`track-error::${res.val?.tag ?? 'unknown'}: ${res.val?.val ?? ''}`);
                err.payload = res.val;
                throw err;
            }
            return res.val;
        },
        async reset() { return session.reset(); },
        dispose() { session.drop?.(); },
    };
}

// -- voice-activity-detection (webrtc-vad) ---------------------------
//
// Resource-based: `Detector.open(driver, instanceHandle, config)`
// yields a Detector handle; subsequent frames go through
// detector.analyze(samples).
//
//   const vad = await cognition.vad();
//   const det = await vad.open({ sampleRateHz: 16000, aggressiveness: 2 });
//   const shape = await det.frameShape();  // samples per frame
//   const decision = await det.analyze(samples);  // 'quiet' | 'speech-started' | ...

export async function createVoiceActivityDetector() {
    const impls = {
        ...makeBrowserPrimitivesImpls({ args: ['vad'] }),
    };
    const { api, driver, instanceHandle } = await _bootComposition({
        composedUrl: '/runtime/vad.wit-composed.wasm',
        bindings: vadBindings,
        impls,
    });
    const Detector = api['tegmentum:ai/voice-activity'].Detector;
    return {
        async open({ sampleRateHz = 16000, aggressiveness = 2, threshold, minSilenceMs } = {}) {
            const res = await Detector.open(driver, instanceHandle, {
                sampleRateHz: sampleRateHz >>> 0,
                aggressiveness: aggressiveness >>> 0,
                threshold,
                minSilenceMs: minSilenceMs !== undefined ? (minSilenceMs >>> 0) : undefined,
            });
            if (res.tag === 'err') {
                const err = new Error(`vad-error::${res.val?.tag ?? 'unknown'}: ${res.val?.val ?? ''}`);
                err.payload = res.val;
                throw err;
            }
            const det = res.val;
            return {
                async analyze(frameSamples) {
                    const r = await det.analyze(frameSamples);
                    if (r.tag === 'err') {
                        const err = new Error(`vad-analyze::${r.val?.tag ?? 'unknown'}: ${r.val?.val ?? ''}`);
                        err.payload = r.val;
                        throw err;
                    }
                    return r.val;
                },
                async frameShape() {
                    return det.frameShape();
                },
                async reset() {
                    return det.reset();
                },
                dispose() { det.drop?.(); },
            };
        },
    };
}

// -- phonemize (static-table demo) -----------------------------------
//
// Pure text-in/text-out — no model, no OPFS, no inference host.
// The embedded word→IPA table is small and self-contained; this
// panel exists to exercise the Wit-components boot path on a
// weightless capability.

export async function createPhonemizer() {
    const impls = {
        ...makeBrowserPrimitivesImpls({ args: ['phonemize'] }),
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/phonemize.wit-composed.wasm',
        bindings: phonemizeBindings,
        impls,
    });
    return {
        async phonemize(text, voice = 'en') {
            if (typeof text !== 'string') {
                throw new TypeError('phonemize: text must be a string');
            }
            const res = await api['tegmentum:ai/phonemize'].phonemize(text, voice);
            if (res.tag === 'err') {
                const err = new Error(`phonemize-error::${res.val?.tag ?? 'unknown'}: ${res.val?.val ?? ''}`);
                err.payload = res.val;
                throw err;
            }
            return res.val;
        },
    };
}

// -- depth (Depth-Anything v2) ---------------------------------------
//
// depth-estimate-component reads model from /models/depth-anything/
// via wasi:filesystem (OPFS seam).  Preprocess: 518×518 letterbox +
// ImageNet norm + CHW; postprocess: per-image normalise-to-[0,1] by
// default.

export async function createDepthEstimator({ modelBytes }) {
    if (!(modelBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.depth: modelBytes must be a Uint8Array');
    }
    await warmupSession(modelBytes);
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['depth'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: [{
                label: '/models/depth-anything',
                files: new Map([['model.onnx', modelBytes]]),
            }],
        }),
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/depth.wit-composed.wasm',
        bindings: depthBindings,
        impls,
    });

    return {
        async estimate(imageBytes, imageFormat, { scale = 'normalized' } = {}) {
            if (!(imageBytes instanceof Uint8Array)) {
                throw new TypeError('estimate: imageBytes must be a Uint8Array');
            }
            if (!IMAGE_FORMATS.includes(imageFormat)) {
                throw new Error(`estimate: imageFormat must be one of ${IMAGE_FORMATS.join(', ')}`);
            }
            const res = await api['tegmentum:ai/depth'].estimate(
                { data: imageBytes, format: imageFormat },
                { scale },
            );
            if (res.tag === 'err') {
                const err = new Error(`depth-error::${res.val?.tag ?? 'unknown'}: ${res.val?.val ?? ''}`);
                err.payload = res.val;
                throw err;
            }
            return res.val;
        },
    };
}

// -- generate (text generation — SmolLM / T5 / etc.) ------------------
//
// The composed artifact at HuggingFaceTB-SmolLM2-135M-Instruct.composed.wasm
// is a ~75 KB component shell — bundled with the scripted / mock LLM
// runtime, not real inference.  Real inference lives on the
// Llama-WebGPU adopt-mode tab (phase-2 ggml-webgpu substrate) + its
// successors.  The createGenerator factory here demonstrates the
// `tegmentum:ai/text-generation` WIT shape through the Wit-components
// path so panel code can be written against the facade before a real
// backend lands here.

export async function createGenerator({
    composedUrl = '/runtime/generate-smollm.wit-composed.wasm',
    bindings = generateSmolLmBindings,
    label = 'generate',
    extraImpls = {},
    env = {},
} = {}) {
    const impls = {
        ...makeBrowserPrimitivesImpls({ args: [label], env }),
        ...extraImpls,
    };
    const { api } = await _bootComposition({ composedUrl, bindings, impls });
    return {
        async generate(prompt, options = {}) {
            if (typeof prompt !== 'string') {
                throw new TypeError('generate: prompt must be a string');
            }
            const events = await api['tegmentum:ai/text-generation'].generate(prompt, {
                maxTokens: options.maxTokens,
                temperature: options.temperature,
                topP: options.topP,
                topK: options.topK,
                seed: options.seed === undefined ? undefined : BigInt(options.seed),
                stopSequences: options.stopSequences,
            });
            // Convert the event list to a joined string + stop reason.
            let text = '';
            let stop = null;
            for (const ev of events) {
                if (ev.tag === 'token') text += ev.val;
                else if (ev.tag === 'done') stop = ev.val;
                else if (ev.tag === 'error') throw new Error(`generate error: ${ev.val}`);
            }
            return { text, stopReason: stop, events };
        },
        async embed(text) {
            if (typeof text !== 'string') {
                throw new TypeError('embed: text must be a string');
            }
            const vec = await api['tegmentum:ai/text-generation'].embed(text);
            return vec instanceof Float32Array ? vec : Float32Array.from(vec);
        },
    };
}

// -- transcribe (Whisper tiny.en) ------------------------------------
//
// whisper-transcribe-component reads two separate ONNX models by
// name — `whisper-encoder` and `whisper-decoder` — plus
// preprocessor_config.json + tokenizer.json metadata.  All staged
// through the wasi:filesystem seam via wasmos:browser/opfs.
//
// Note: inference-provider-ort's load_bundle treats each MODEL_NAME
// as a directory under `/models/`.  So we need:
//   /models/whisper-encoder/{model.onnx, preprocessor_config.json}
//   /models/whisper-decoder/{model.onnx, tokenizer.json, …}

export async function createTranscriber({
    encoderBytes,
    decoderBytes,
    tokenizerBytes,
    preprocessorBytes,
    generationBytes,
}) {
    for (const [name, b] of [
        ['encoderBytes', encoderBytes],
        ['decoderBytes', decoderBytes],
        ['tokenizerBytes', tokenizerBytes],
        ['preprocessorBytes', preprocessorBytes],
    ]) {
        if (!(b instanceof Uint8Array)) {
            throw new TypeError(`cognition.transcribe: ${name} must be a Uint8Array`);
        }
    }
    await warmupSession(encoderBytes);
    await warmupSession(decoderBytes);
    const encoderFiles = new Map([
        ['model.onnx', encoderBytes],
        ['preprocessor_config.json', preprocessorBytes],
    ]);
    const decoderFiles = new Map([
        ['model.onnx', decoderBytes],
        ['tokenizer.json', tokenizerBytes],
        ['preprocessor_config.json', preprocessorBytes],
    ]);
    if (generationBytes instanceof Uint8Array) {
        decoderFiles.set('generation_config.json', generationBytes);
    }
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['transcribe-whisper'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: [
                { label: '/models/whisper-encoder', files: encoderFiles },
                { label: '/models/whisper-decoder', files: decoderFiles },
            ],
        }),
        'tegmentum:ai/cancel': { 'is-cancelled': () => false },
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/transcribe-whisper.wit-composed.wasm',
        bindings: transcribeWhisperBindings,
        impls,
    });

    return {
        /**
         * Transcribe mono 16 kHz samples into text.
         * @param {Float32Array} samples
         * @param {object} opts  {language?, prompt?, translate?, temperature?}
         */
        async transcribe(samples, opts = {}) {
            if (!(samples instanceof Float32Array)) {
                throw new TypeError('transcribe: samples must be a Float32Array (mono @ 16000 Hz)');
            }
            const audio = { sampleRate: 16000, channels: 1, samples };
            const res = await api['tegmentum:ai/transcribe'].transcribe(
                audio,
                {
                    model: undefined,
                    language: opts.language,
                    prompt: opts.prompt,
                    translate: !!opts.translate,
                    temperature: opts.temperature,
                },
            );
            if (res.tag === 'err') {
                const err = new Error(`transcribe-error::${res.val?.tag ?? 'unknown'}: ${res.val?.val ?? ''}`);
                err.payload = res.val;
                throw err;
            }
            return res.val;
        },
    };
}

// -- image-classify-vit (ViT ImageNet-1k) ----------------------------
//
// cognition-vit-component-ort reads the model from
// `/models/vit/model.onnx` via wasi:filesystem, then exposes
// `classify(data: list<f32>, height, width, {top-k})`.  Caller
// supplies pre-normalized CHW float data (ImageNet mean/std applied
// panel-side); the model handles the rest.

export async function createViTClassifier({ modelBytes } = {}) {
    if (!(modelBytes instanceof Uint8Array)) {
        throw new TypeError('cognition.classifyVit: modelBytes must be a Uint8Array');
    }
    await warmupSession(modelBytes);
    const impls = {
        'host:onnx-runtime/runtime@0.1.0': makeOnnxImpls(),
        ...makeBrowserPrimitivesImpls({ args: ['classify-vit'] }),
        'wasmos:browser/opfs@0.1.0': makeMemoryOpfsImpls({
            preopens: [{
                label: '/models/vit',
                files: new Map([['model.onnx', modelBytes]]),
            }],
        }),
    };
    const { api } = await _bootComposition({
        composedUrl: '/runtime/image-classify-vit.wit-composed.wasm',
        bindings: imageClassifyVitBindings,
        impls,
    });

    return {
        async classify(pixelData, height, width, { topK = 5 } = {}) {
            if (!(pixelData instanceof Float32Array)) {
                throw new TypeError('classify: pixelData must be a Float32Array of normalised CHW floats');
            }
            // Guest expects list<f32> — wit-js-bindgen's Uint8Array
            // fast path isn't on f32, but the encoder has a
            // TAG_LIST_F32_VIEW fast path when items instanceof Float32Array.
            const res = await api['tegmentum:ai/image-classification'].classify(
                pixelData,
                height >>> 0,
                width >>> 0,
                { topK: topK >>> 0 },
            );
            if (res.tag === 'err') {
                const caseName = res.val?.tag ?? 'unknown';
                const message = res.val?.val ?? '';
                const err = new Error(`classify-vit::${caseName}: ${message}`);
                err.payload = { tag: caseName, val: message };
                throw err;
            }
            return res.val ?? [];
        },
    };
}

// -- classify (LiteRT; browser-side via @litertjs/core) --------------
export async function createClassifier({ modelBytes, imageBytes } = {}) {
    const preopens = [];
    if (modelBytes instanceof Uint8Array) {
        preopens.push({ label: '/models', files: new Map([['mobilenet.tflite', modelBytes]]) });
    }
    if (imageBytes instanceof Uint8Array) {
        preopens.push({ label: '/inputs', files: new Map([['input.png', imageBytes]]) });
    }
    const browserImageImpls = createBrowserImpls();
    const impls = {
        'host:litert-runtime/runtime@0.1.0': makeLiteRtImpls(),
        ...browserImageImpls,
        'tegmentum:cognition-model-store/types@0.1.0': {},
        ...makeBrowserPrimitivesImpls({ args: ['classify'] }),
        'wasmos:browser/opfs@0.1.0': preopens.length > 0
            ? makeMemoryOpfsImpls({ preopens })
            : undefined,
    };
    // Strip undefined so the dispatcher falls back to the default
    // console-stub opfs when nothing is staged.
    if (!impls['wasmos:browser/opfs@0.1.0']) delete impls['wasmos:browser/opfs@0.1.0'];
    const { api, composedBytes } = await _bootComposition({
        composedUrl: '/runtime/classify-litert.wit-composed.wasm',
        bindings: classifyBindings,
        impls,
    });
    return {
        async classify(imagePath, modelPath) {
            if (typeof imagePath !== 'string' || typeof modelPath !== 'string') {
                return { instantiated: true, composedBytes };
            }
            const res = await api['tegmentum:wasi-nn-image-classify-smoke/tester'].classify(
                imagePath,
                modelPath,
            );
            if (res.tag === 'err') throw new Error(`classify failed: ${res.val}`);
            return res.val;
        },
    };
}

// -- ref-based facade + pool (Phase 1 pilot) -------------------------
//
// Shifts from byte-level primitives (`cognition.embed({onnxBytes, …})`)
// to ref-level lifecycle management (`cognition.load(ref)`).  The
// facade walks REMOTE → CACHED (xet-model-fetch) → MATERIALIZED
// (warmupSession) → DEVICE_RESIDENT/WARM (composed-guest instantiate)
// itself; callers get a Model handle with capability-specific methods.
//
// See docs/model-lifecycle-plan-2026-10-03.md.
//
// Registry maps HF-style refs to the per-capability metadata the loader
// needs (artifact list, capability tag, and — for embed — the facade-
// internal model key).  Adding a new ref is one entry.

const REF_REGISTRY = {
    // --- embed capability ----------------------------------------
    'intfloat/e5-small-v2': {
        capability: 'embed',
        model: 'e5',
        namespace: 'cognition-e5-small-v2',
        hfRepo: 'intfloat/e5-small-v2',
        modelRef: { namespace: 'intfloat', name: 'e5-small-v2', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
    },
    'nomic-ai/nomic-embed-text-v1.5': {
        capability: 'embed',
        model: 'nomic',
        namespace: 'cognition-nomic-embed-text-v1.5',
        hfRepo: 'nomic-ai/nomic-embed-text-v1.5',
        modelRef: { namespace: 'nomic-ai', name: 'nomic-embed-text-v1.5', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
    },
    'sentence-transformers/all-MiniLM-L6-v2': {
        capability: 'embed',
        model: 'minilm',
        namespace: 'cognition-all-minilm-l6-v2',
        hfRepo: 'sentence-transformers/all-MiniLM-L6-v2',
        modelRef: { namespace: 'sentence-transformers', name: 'all-MiniLM-L6-v2', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
    },
    // --- ner capability ------------------------------------------
    'onnx-community/gliner_medium-v2.1': {
        capability: 'ner',
        namespace: 'cognition-gliner_medium-v2.1',
        hfRepo: 'onnx-community/gliner_medium-v2.1',
        modelRef: { namespace: 'onnx-community', name: 'gliner_medium-v2.1', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model_q4.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
    },
    // --- detect capability ---------------------------------------
    'salim4n/yolov8n-detect-onnx': {
        capability: 'detect',
        namespace: 'cognition-yolov8n',
        hfRepo: 'salim4n/yolov8n-detect-onnx',
        modelRef: { namespace: 'salim4n', name: 'yolov8n-detect-onnx', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'yolov8n-onnx-web/yolov8n.onnx' },
        ],
        labels: 'coco80', // facade-side preset
        modelName: 'yolov8n',
        composedUrl: '/runtime/detect.wit-composed.wasm',
        staging: 'artifact-service',
    },
    // DETR — set-based transformer detector (no NMS).  Same WIT
    // (`tegmentum:ai/vision`) as YOLOv8n; different composed artifact
    // because the postprocess head differs (encoder-decoder with
    // learned object queries).
    'Xenova/detr-resnet-50': {
        capability: 'detect',
        namespace: 'cognition-detr-resnet-50',
        hfRepo: 'Xenova/detr-resnet-50',
        modelRef: { namespace: 'Xenova', name: 'detr-resnet-50', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'onnx/model.onnx' },
        ],
        labels: 'coco80',
        modelName: 'detr',
        composedUrl: '/runtime/detect-detr.wit-composed.wasm',
        staging: 'opfs',
    },
    // RT-DETR — real-time DETR variant with query-based decoder.  Same
    // `tegmentum:ai/vision` WIT; the detect-component auto-detects the
    // model kind from the input tensor name (`pixel_values` → RT-DETR,
    // `images` → YOLO) and switches postprocess paths accordingly.
    //
    // Routes through the detect-detr composed artifact (OPFS staging)
    // because RT-DETR shares DETR's preprocessing shape (direct resize,
    // no letterbox) + lives in a public ONNX repo (unlike DETR's gated
    // original).
    // --- ocr capability ------------------------------------------
    //
    // CRAFT text-detect + TrOCR recognize pipeline.  The composed
    // guest loads three bundles via wasi:filesystem (CRAFT, TrOCR
    // encoder, TrOCR decoder); the encoder bundle carries
    // tokenizer.json + preprocessor_config.json + generation_config.json
    // as metadata.
    //
    // The REF key is a composite identifier because OCR is a
    // pipeline over two HF repos (CRAFT text-detector + TrOCR
    // recognizer); modelRef picks one, with a sidecar for the other.
    'cognition://ocr/craft+trocr-small-printed': {
        capability: 'ocr',
        namespace: 'cognition-ocr-craft-trocr-small',
        modelRef: { namespace: 'cognition', name: 'ocr-craft-trocr-small-printed', revision: 'main' },
        artifacts: [
            // CRAFT text detector (inference4j repackage; 81 MB raw)
            { runtime: 'craft',       repo: 'inference4j/craft-mlt-25k',   path: 'model.onnx' },
            // TrOCR small-printed encoder + decoder (quantized ~22+39 MB)
            { runtime: 'encoder',     repo: 'Xenova/trocr-small-printed',  path: 'onnx/encoder_model_quantized.onnx' },
            { runtime: 'decoder',     repo: 'Xenova/trocr-small-printed',  path: 'onnx/decoder_model_merged_quantized.onnx' },
            { runtime: 'tokenizer',   repo: 'Xenova/trocr-small-printed',  path: 'tokenizer.json' },
            { runtime: 'preprocessor', repo: 'Xenova/trocr-small-printed', path: 'preprocessor_config.json' },
            { runtime: 'generation',  repo: 'Xenova/trocr-small-printed',  path: 'generation_config.json' },
        ],
    },
    // SAM-2 lane — diffusionstudio's SAM-2.1-tiny ONNX export.
    // Full SAM-2 video-mode graph (vision_encoder + mask_decoder +
    // memory_attention + memory_encoder + pointer_tpos).  Different
    // tensor shape than cognition's segment-sam2-component expects
    // (multi-scale feats0/1/2 vs. image_embed), so this REF is a
    // marker for the public-ONNX availability; a bridge component
    // or shape adaptation is needed before the segment-sam2 panel
    // auto-loads it.
    'diffusionstudio/sam2.1-tiny-video-onnx-fp16': {
        capability: 'segment-sam2',
        namespace: 'cognition-sam2-tiny-video',
        hfRepo: 'diffusionstudio/sam2.1-tiny-video-onnx-fp16',
        modelRef: { namespace: 'diffusionstudio', name: 'sam2.1-tiny-video-onnx-fp16', revision: 'main' },
        artifacts: [
            { runtime: 'vision_encoder', path: 'onnx/vision_encoder.onnx' },
            { runtime: 'mask_decoder',   path: 'onnx/mask_decoder.onnx' },
            { runtime: 'memory_attention', path: 'onnx/memory_attention.onnx' },
            { runtime: 'memory_encoder',   path: 'onnx/memory_encoder.onnx' },
            { runtime: 'pointer_tpos',     path: 'onnx/pointer_tpos.onnx' },
        ],
        // Shape mismatch — see docs/upstream-work-plan-2026-10-04.md Item 8.
        shapeAdaptation: 'diffusionstudio-sam2.1-tiny',
    },
    // Flow lane — OpenCV's RAFT ONNX quantized export.  Component
    // auto-detects input tensor names positionally (first two inputs
    // are frame-A/frame-B regardless of their names) so the opencv
    // export's unnamed `0`/`1` inputs route through unchanged.
    'cognition://flow/raft': {
        capability: 'flow',
        namespace: 'cognition-flow-raft',
        hfRepo: 'opencv/optical_flow_estimation_raft',
        modelRef: { namespace: 'opencv', name: 'optical_flow_estimation_raft', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'optical_flow_estimation_raft_2023aug_int8bq.onnx' },
        ],
    },
    // Classify LiteRT lane — MobileNet V2 TFLite through the
    // host:litert-runtime WIT seam.  Uses the browser-side LiteRT
    // runtime (makeLiteRtImpls, backed by @litertjs/core).
    'imacdonald/mobilenet_v2_1.0_224-tflite': {
        capability: 'classify-litert',
        namespace: 'cognition-mobilenet-v2-tflite',
        hfRepo: 'imacdonald/mobilenet_v2_1.0_224-tflite',
        modelRef: { namespace: 'imacdonald', name: 'mobilenet_v2_1.0_224-tflite', revision: 'main' },
        artifacts: [
            { runtime: 'tflite', path: 'model.tflite' },
            { runtime: 'labels', path: 'labels.txt' },
        ],
    },
    // Track lane — same YOLOv8n weights as the detect lane, but the
    // REF_REGISTRY key must be distinct because capability routes
    // through switch (detect vs track).  Alias ref keeps the HF repo
    // auto-fetch while the modelRef identifies the real repo for xet.
    'cognition://track/yolov8n': {
        capability: 'track',
        namespace: 'cognition-track-yolov8n',
        hfRepo: 'salim4n/yolov8n-detect-onnx',
        modelRef: { namespace: 'salim4n', name: 'yolov8n-detect-onnx', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'yolov8n-onnx-web/yolov8n.onnx' },
        ],
        modelName: 'yolov8n',
    },
    'onnx-community/rtdetr_r50vd_coco_o365': {
        capability: 'detect',
        namespace: 'cognition-rtdetr-r50vd-coco-o365',
        hfRepo: 'onnx-community/rtdetr_r50vd_coco_o365',
        modelRef: { namespace: 'onnx-community', name: 'rtdetr_r50vd_coco_o365', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'onnx/model.onnx' },
        ],
        labels: 'coco80',
        modelName: 'rtdetr',
        composedUrl: '/runtime/detect-detr.wit-composed.wasm',
        staging: 'opfs',
    },
    // --- classify-vit capability ---------------------------------
    //
    // Google ViT-B/16 fine-tuned on ImageNet-1k.  Xenova's public
    // ONNX repackage ships one `onnx/model.onnx` + `config.json` with
    // the 1000-class id2label table.
    'Xenova/vit-base-patch16-224': {
        capability: 'classify-vit',
        namespace: 'cognition-vit-base-patch16-224',
        hfRepo: 'Xenova/vit-base-patch16-224',
        modelRef: { namespace: 'Xenova', name: 'vit-base-patch16-224', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',   path: 'onnx/model.onnx' },
            { runtime: 'config', path: 'config.json' },
        ],
    },
    // --- depth capability ----------------------------------------
    //
    // Depth-Anything V2 (small) — Xenova's ONNX repackage of the
    // original DPT-family transformer.  518×518 input, single-model
    // (no two-graph), ImageNet mean/std.
    'Xenova/depth-anything-small-hf': {
        capability: 'depth',
        namespace: 'cognition-depth-anything-small',
        hfRepo: 'Xenova/depth-anything-small-hf',
        modelRef: { namespace: 'Xenova', name: 'depth-anything-small-hf', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'onnx/model_quantized.onnx' },
        ],
    },
    // --- generate capability -------------------------------------
    //
    // The composed artifact is a thin component shell (~75 KB)
    // wrapping the scripted/mock LLM runtime — demonstrates the
    // tegmentum:ai/text-generation WIT shape through the facade.
    // Real LLM inference stays on the Llama-WebGPU adopt-mode tab
    // until a WebGPU-backed generate lane lands.
    'HuggingFaceTB/SmolLM2-135M-Instruct': {
        capability: 'generate',
        namespace: 'cognition-smollm2-135m-instruct',
        hfRepo: 'HuggingFaceTB/SmolLM2-135M-Instruct',
        modelRef: { namespace: 'HuggingFaceTB', name: 'SmolLM2-135M-Instruct', revision: 'main' },
        artifacts: [], // weights are mocked; no HF fetch required
        backend: 'smollm',
    },
    // Second-source variants proving the LLM-engine WIT slot's
    // substitutability — same adapter, different satisfier, different
    // observable output, same `tegmentum:ai/text-generation` surface.
    'cognition://generate/via-mock': {
        capability: 'generate',
        namespace: 'cognition-generate-via-mock',
        modelRef: { namespace: 'cognition', name: 'via-mock', revision: 'local' },
        artifacts: [],
        backend: 'via-mock',
    },
    'cognition://generate/via-scripted': {
        capability: 'generate',
        namespace: 'cognition-generate-via-scripted',
        modelRef: { namespace: 'cognition', name: 'via-scripted', revision: 'local' },
        artifacts: [],
        backend: 'via-scripted',
    },
    'cognition://generate/via-openai-remote': {
        capability: 'generate',
        namespace: 'cognition-generate-via-openai-remote',
        modelRef: { namespace: 'cognition', name: 'via-openai-remote', revision: 'local' },
        artifacts: [],
        backend: 'via-openai-remote',
    },
    // TinyLlama 1.1B Chat via GGUF through ggml-webgpu-consumer.
    // Quantized Q4_K_M (~637 MB) — single-file GGUF with weights +
    // tokenizer + chat template.  Imports cognition:ggml-webgpu-consumer/backend
    // which the browser-side JS lane (web/src/runtime/ggml-webgpu-lane.js)
    // satisfies.
    'TheBloke/TinyLlama-1.1B-Chat-v1.0-GGUF': {
        capability: 'generate',
        namespace: 'cognition-tinyllama-1.1b-chat-ggml-webgpu',
        hfRepo: 'TheBloke/TinyLlama-1.1B-Chat-v1.0-GGUF',
        modelRef: { namespace: 'TheBloke', name: 'TinyLlama-1.1B-Chat-v1.0-GGUF', revision: 'main' },
        artifacts: [
            { runtime: 'gguf', path: 'tinyllama-1.1b-chat-v1.0.Q4_K_M.gguf' },
        ],
        backend: 'via-ggml-webgpu',
    },
    // T5-small via Xenova's ONNX repackage.  Three-session encoder-
    // decoder with KV cache (encoder + decoder-first + decoder-with-past).
    // Quantized total ~114 MB.
    'Xenova/t5-small': {
        capability: 'generate',
        namespace: 'cognition-generate-via-t5-small',
        hfRepo: 'Xenova/t5-small',
        modelRef: { namespace: 'Xenova', name: 't5-small', revision: 'main' },
        artifacts: [
            { runtime: 'encoder',         path: 'onnx/encoder_model_quantized.onnx' },
            { runtime: 'decoder',         path: 'onnx/decoder_model_quantized.onnx' },
            { runtime: 'decoderWithPast', path: 'onnx/decoder_with_past_model_quantized.onnx' },
        ],
        backend: 'via-t5',
    },
    // --- transcribe capability -----------------------------------
    //
    // Xenova's Whisper-tiny.en ONNX repackage.  Quantized variants
    // (~40 MB total vs ~140 MB fp32) keep the browser demo tractable
    // without perceptible quality loss on the tiny.en class.
    'Xenova/whisper-tiny.en': {
        capability: 'transcribe',
        namespace: 'cognition-whisper-tiny.en',
        hfRepo: 'Xenova/whisper-tiny.en',
        modelRef: { namespace: 'Xenova', name: 'whisper-tiny.en', revision: 'main' },
        artifacts: [
            { runtime: 'encoder',      path: 'onnx/encoder_model_quantized.onnx' },
            { runtime: 'decoder',      path: 'onnx/decoder_model_merged_quantized.onnx' },
            { runtime: 'tokenizer',    path: 'tokenizer.json' },
            { runtime: 'preprocessor', path: 'preprocessor_config.json' },
            { runtime: 'generation',   path: 'generation_config.json' },
        ],
    },
    // --- segment capability --------------------------------------
    //
    // SegFormer-b0 on ADE20k (150 classes) — the model-family
    // `segment-component/src/lib.rs` targets (SegFormer / DeepLabV3+
    // family; 512x512 pixel_values input, [N, C, H, W] logits
    // output, ImageNet mean/std normalisation).
    //
    // Note: onnx-community/segformer-b0-finetuned-ade-512-512 is
    // gated / returns 401 on anonymous HF access; Xenova's public
    // repackage is the equivalent artifact (same weights).
    'Xenova/segformer-b0-finetuned-ade-512-512': {
        capability: 'segment',
        namespace: 'cognition-segformer-b0-ade',
        hfRepo: 'Xenova/segformer-b0-finetuned-ade-512-512',
        modelRef: { namespace: 'Xenova', name: 'segformer-b0-finetuned-ade-512-512', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'onnx/model.onnx' },
        ],
        labels: 'ade20k',
    },
    // --- new-capabilities 2026-10-04 ----------------------------------
    //
    // Each REF below is paired with a crates/<name>-component that
    // compiles clean on wasm32-wasip1; the browser-side composed
    // artifact lands with the next wasmos-compose pass.  Facades
    // delegate through `cognition.load({ref})` and surface a
    // `composed-artifact-pending` message when the composed .wasm
    // hasn't been staged yet.  See
    // docs/new-capabilities-plan-2026-10-04.md.

    // S1 — Background removal / image matting.
    'briaai/RMBG-1.4': {
        capability: 'matte',
        namespace: 'cognition-rmbg-1.4',
        hfRepo: 'briaai/RMBG-1.4',
        modelRef: { namespace: 'briaai', name: 'RMBG-1.4', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'onnx/model.onnx' },
        ],
        modelName: 'rmbg',
        composedUrl: '/runtime/matte.wit-composed.wasm',
        staging: 'opfs',
    },
    // S2 — Super-resolution (SwinIR x2 / Real-ESRGAN x4).
    'Xenova/swin2sr-classical-sr-x2-64': {
        capability: 'upscale',
        namespace: 'cognition-swin2sr-x2',
        hfRepo: 'Xenova/swin2sr-classical-sr-x2-64',
        modelRef: { namespace: 'Xenova', name: 'swin2sr-classical-sr-x2-64', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'onnx/model.onnx' },
        ],
        modelName: 'swin2sr',
        composedUrl: '/runtime/upscale.wit-composed.wasm',
        staging: 'opfs',
    },
    // S3 — CLIP zero-shot image classification.
    'Xenova/clip-vit-base-patch32': {
        capability: 'zero-shot-image-classify',
        namespace: 'cognition-clip-vit-base-patch32',
        hfRepo: 'Xenova/clip-vit-base-patch32',
        modelRef: { namespace: 'Xenova', name: 'clip-vit-base-patch32', revision: 'main' },
        artifacts: [
            { runtime: 'vision_model', path: 'onnx/vision_model.onnx' },
            { runtime: 'text_model',   path: 'onnx/text_model.onnx' },
            { runtime: 'tokenizer',    path: 'tokenizer.json' },
        ],
        modelName: 'clip',
        composedUrl: '/runtime/clip-zero-shot.wit-composed.wasm',
        staging: 'opfs',
    },
    // S4 — Cross-encoder reranker.
    'BAAI/bge-reranker-base': {
        capability: 'rerank',
        namespace: 'cognition-bge-reranker-base',
        hfRepo: 'BAAI/bge-reranker-base',
        modelRef: { namespace: 'BAAI', name: 'bge-reranker-base', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
        modelName: 'bge-reranker',
        composedUrl: '/runtime/rerank.wit-composed.wasm',
        staging: 'opfs',
    },
    'Xenova/ms-marco-MiniLM-L-6-v2': {
        capability: 'rerank',
        namespace: 'cognition-ms-marco-minilm-l-6',
        hfRepo: 'Xenova/ms-marco-MiniLM-L-6-v2',
        modelRef: { namespace: 'Xenova', name: 'ms-marco-MiniLM-L-6-v2', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
        modelName: 'bge-reranker',
        composedUrl: '/runtime/rerank.wit-composed.wasm',
        staging: 'opfs',
    },
    // M3 — Face detection (RetinaFace).
    'Xenova/retinaface-resnet50': {
        capability: 'face-detect',
        namespace: 'cognition-retinaface-resnet50',
        hfRepo: 'Xenova/retinaface-resnet50',
        modelRef: { namespace: 'Xenova', name: 'retinaface-resnet50', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'onnx/model.onnx' },
        ],
        modelName: 'retinaface',
        composedUrl: '/runtime/face-detect.wit-composed.wasm',
        staging: 'opfs',
    },
    // M1 — MediaPipe FaceMesh.
    'cognition://face-landmark/mediapipe': {
        capability: 'face-landmark',
        namespace: 'cognition-face-landmark-mediapipe',
        hfRepo: 'google/mediapipe-face',
        modelRef: { namespace: 'google', name: 'mediapipe-face', revision: 'main' },
        artifacts: [
            { runtime: 'detector',  path: 'face_detection_short_range.tflite' },
            { runtime: 'landmarker', path: 'face_landmark.tflite' },
        ],
        composedUrl: '/runtime/face-landmark.wit-composed.wasm',
        staging: 'opfs',
    },
    // M2 — Pose landmarks (MoveNet single-pose lightning).
    'cognition://pose-landmark/movenet': {
        capability: 'pose-landmark',
        namespace: 'cognition-pose-landmark-movenet',
        hfRepo: 'google/movenet-singlepose-lightning',
        modelRef: { namespace: 'google', name: 'movenet-singlepose-lightning', revision: 'main' },
        artifacts: [
            { runtime: 'tflite', path: 'movenet_singlepose_lightning.tflite' },
        ],
        composedUrl: '/runtime/pose-landmark.wit-composed.wasm',
        staging: 'opfs',
    },
    // M4 — ViT-GPT2 image captioning.
    'nlpconnect/vit-gpt2-image-captioning': {
        capability: 'caption',
        namespace: 'cognition-vit-gpt2-captioning',
        hfRepo: 'Xenova/vit-gpt2-image-captioning',
        modelRef: { namespace: 'Xenova', name: 'vit-gpt2-image-captioning', revision: 'main' },
        artifacts: [
            { runtime: 'encoder',   path: 'onnx/encoder_model.onnx' },
            { runtime: 'decoder',   path: 'onnx/decoder_model_merged.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
        composedUrl: '/runtime/caption.wit-composed.wasm',
        staging: 'opfs',
    },

    // --- second-batch capabilities 2026-10-04 -----------------------
    //
    // Added under docs/second-batch-capabilities-plan-2026-10-04.md.
    // Each REF pairs with a crates/<name>-component that compiles
    // clean on wasm32-wasip1; browser-side composed artifact pending
    // the wasmos-compose pass.

    // N1 — Zero-shot text classification (BART-MNLI).
    'Xenova/bart-large-mnli': {
        capability: 'zero-shot-text-classify',
        namespace: 'cognition-bart-large-mnli',
        hfRepo: 'Xenova/bart-large-mnli',
        modelRef: { namespace: 'Xenova', name: 'bart-large-mnli', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
        modelName: 'bart-mnli',
        composedUrl: '/runtime/zero-shot-text-classify.wit-composed.wasm',
        staging: 'opfs',
    },
    'Xenova/distilbart-mnli-12-1': {
        capability: 'zero-shot-text-classify',
        namespace: 'cognition-distilbart-mnli',
        hfRepo: 'Xenova/distilbart-mnli-12-1',
        modelRef: { namespace: 'Xenova', name: 'distilbart-mnli-12-1', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
        modelName: 'bart-mnli',
        composedUrl: '/runtime/zero-shot-text-classify.wit-composed.wasm',
        staging: 'opfs',
    },

    // N2 — Sentiment analysis.
    'Xenova/distilbert-base-uncased-finetuned-sst-2-english': {
        capability: 'sentiment',
        namespace: 'cognition-distilbert-sst2',
        hfRepo: 'Xenova/distilbert-base-uncased-finetuned-sst-2-english',
        modelRef: { namespace: 'Xenova', name: 'distilbert-base-uncased-finetuned-sst-2-english', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
            { runtime: 'config',    path: 'config.json' },
        ],
        modelName: 'sentiment',
        composedUrl: '/runtime/sentiment.wit-composed.wasm',
        staging: 'opfs',
    },
    'Xenova/twitter-roberta-base-sentiment-latest': {
        capability: 'sentiment',
        namespace: 'cognition-twitter-roberta-sentiment',
        hfRepo: 'Xenova/twitter-roberta-base-sentiment-latest',
        modelRef: { namespace: 'Xenova', name: 'twitter-roberta-base-sentiment-latest', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
            { runtime: 'config',    path: 'config.json' },
        ],
        modelName: 'sentiment',
        composedUrl: '/runtime/sentiment.wit-composed.wasm',
        staging: 'opfs',
    },

    // N3 — Extractive question answering.
    'Xenova/distilbert-base-cased-distilled-squad': {
        capability: 'qa',
        namespace: 'cognition-distilbert-squad',
        hfRepo: 'Xenova/distilbert-base-cased-distilled-squad',
        modelRef: { namespace: 'Xenova', name: 'distilbert-base-cased-distilled-squad', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
        modelName: 'distilbert-squad',
        composedUrl: '/runtime/qa.wit-composed.wasm',
        staging: 'opfs',
    },

    // N4 — Fill-mask / MLM.
    'Xenova/bert-base-uncased': {
        capability: 'fill-mask',
        namespace: 'cognition-bert-base-uncased',
        hfRepo: 'Xenova/bert-base-uncased',
        modelRef: { namespace: 'Xenova', name: 'bert-base-uncased', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
        modelName: 'bert-mlm',
        composedUrl: '/runtime/fill-mask.wit-composed.wasm',
        staging: 'opfs',
    },

    // N5 — Audio classification (YAMNet).
    'cognition://audio-classify/yamnet': {
        capability: 'audio-classify',
        namespace: 'cognition-yamnet',
        hfRepo: 'google/yamnet',
        modelRef: { namespace: 'google', name: 'yamnet', revision: 'main' },
        artifacts: [
            { runtime: 'tflite',    path: 'yamnet.tflite' },
            { runtime: 'labels',    path: 'yamnet_class_map.csv' },
        ],
        modelName: 'yamnet',
        composedUrl: '/runtime/audio-classify.wit-composed.wasm',
        staging: 'opfs',
    },

    // --- third-batch capabilities 2026-10-04 ------------------------
    //
    // T1 — Image colorization (DDColor paper tiny).
    'onnx-community/ddcolor-paper-tiny': {
        capability: 'colorize',
        namespace: 'cognition-ddcolor-paper-tiny',
        hfRepo: 'onnx-community/ddcolor-paper-tiny',
        modelRef: { namespace: 'onnx-community', name: 'ddcolor-paper-tiny', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'onnx/model.onnx' },
        ],
        modelName: 'ddcolor',
        composedUrl: '/runtime/colorize.wit-composed.wasm',
        staging: 'opfs',
    },

    // T2 — Zero-shot object detection (OWLv2).
    'Xenova/owlv2-base-patch16-ensemble': {
        capability: 'zero-shot-detect',
        namespace: 'cognition-owlv2-base-ensemble',
        hfRepo: 'Xenova/owlv2-base-patch16-ensemble',
        modelRef: { namespace: 'Xenova', name: 'owlv2-base-patch16-ensemble', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
        ],
        modelName: 'owlv2',
        composedUrl: '/runtime/zero-shot-detect.wit-composed.wasm',
        staging: 'opfs',
    },

    // T3 — Document layout (LayoutLMv3).
    'Xenova/layoutlmv3-base': {
        capability: 'document-layout',
        namespace: 'cognition-layoutlmv3-base',
        hfRepo: 'Xenova/layoutlmv3-base',
        modelRef: { namespace: 'Xenova', name: 'layoutlmv3-base', revision: 'main' },
        artifacts: [
            { runtime: 'onnx',      path: 'onnx/model.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
            { runtime: 'config',    path: 'config.json' },
        ],
        modelName: 'layoutlmv3',
        composedUrl: '/runtime/document-layout.wit-composed.wasm',
        staging: 'opfs',
    },

    // Needle text (Cactus Compute) — text completion through Cactus's
    // shipped `needle.component.wasm` (4.25 MB, Apache-2.0).  Text verbs
    // only; audio transcribe uses the Whistle REF below (blocked on
    // upstream Cactus WIT extension — see
    // docs/whistle-integration-plan-2026-10-09.md).
    'Cactus-Compute/needle3': {
        capability: 'generate',
        namespace: 'cognition-cactus-needle3',
        hfRepo: 'Cactus-Compute/needle3',
        modelRef: { namespace: 'Cactus-Compute', name: 'needle3', revision: 'main' },
        artifacts: [
            { runtime: 'cact', path: 'needle3.cact' },
        ],
        modelName: 'needle3',
        backend: 'needle-text',
        composedUrl: '/runtime/needle-text.wit-composed.wasm',
        staging: 'opfs',
    },

    // Whistle (Cactus Compute) — new Needle `.cact` runtime lane.
    // See docs/whistle-integration-plan-2026-10-09.md.  Browser-side
    // composed .wasm is pending the native satisfier (wraps
    // libneedle.a from Cactus's WASI prebuilt).
    // Needle 3 VLM — image → caption via host:cactus-engine.
    // Lane: cactus-engine port (W7.c in docs/cactus-engine-port-plan-2026-10-09.md).
    // Pending kernel port at ~/git/cactus-wasm/wasip2-port.
    'cognition://needle-vlm/needle3': {
        capability: 'needle-vlm',
        namespace: 'cognition-needle3-vlm',
        hfRepo: 'Cactus-Compute/needle3',
        modelRef: { namespace: 'Cactus-Compute', name: 'needle3', revision: 'main' },
        artifacts: [
            { runtime: 'cact', path: 'needle3.cact' },
        ],
        modelName: 'needle3-vlm',
        composedUrl: '/runtime/needle-vlm.wit-composed.wasm',
        staging: 'opfs',
    },
    // Needle 3 tool-call — text/audio → structured function_calls JSON.
    // Lane: cactus-engine port (W7.d).  Pending kernel port.
    'cognition://needle-tool-call/needle3': {
        capability: 'needle-tool-call',
        namespace: 'cognition-needle3-tool-call',
        hfRepo: 'Cactus-Compute/needle3',
        modelRef: { namespace: 'Cactus-Compute', name: 'needle3', revision: 'main' },
        artifacts: [
            { runtime: 'cact', path: 'needle3.cact' },
        ],
        modelName: 'needle3-tool-call',
        composedUrl: '/runtime/needle-tool-call.wit-composed.wasm',
        staging: 'opfs',
    },

    'Cactus-Compute/whistle': {
        capability: 'whistle',
        namespace: 'cognition-cactus-whistle',
        hfRepo: 'Cactus-Compute/whistle',
        modelRef: { namespace: 'Cactus-Compute', name: 'whistle', revision: 'main' },
        artifacts: [
            { runtime: 'cact', path: 'whistle.cact' },
        ],
        modelName: 'whistle',
        composedUrl: '/runtime/whistle.wit-composed.wasm',
        staging: 'opfs',
    },

    // Vela 2.0 — vllm-sr/Vela-2.0-0.3B semantic-routing / decision-model
    // (22-layer ModernBERT encoder, apache-2.0, multilingual, 8K-32K
    // context).  See docs/vela2-integration-plan-2026-10-09.md.
    'vllm-sr/Vela-2.0-0.3B': {
        capability: 'vela2-decide',
        namespace: 'cognition-vela2-0.3b',
        hfRepo: 'vllm-sr/Vela-2.0-0.3B',
        modelRef: { namespace: 'vllm-sr', name: 'Vela-2.0-0.3B', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'onnx/model_fp16.onnx' },
            { runtime: 'tokenizer', path: 'tokenizer.json' },
            { runtime: 'calibration', path: 'calibration.json' },
        ],
        modelName: 'vela2-decide',
        composedUrl: '/runtime/vela2-decide.wit-composed.wasm',
        staging: 'opfs',
    },

    // T4 — Face embedding (FaceNet).
    'Xenova/facenet-pytorch-vggface2': {
        capability: 'face-embed',
        namespace: 'cognition-facenet-vggface2',
        hfRepo: 'Xenova/facenet-pytorch-vggface2',
        modelRef: { namespace: 'Xenova', name: 'facenet-pytorch-vggface2', revision: 'main' },
        artifacts: [
            { runtime: 'onnx', path: 'onnx/model.onnx' },
        ],
        modelName: 'facenet',
        composedUrl: '/runtime/face-embed.wit-composed.wasm',
        staging: 'opfs',
    },
};

const COCO_80 = [
    'person', 'bicycle', 'car', 'motorcycle', 'airplane', 'bus', 'train', 'truck', 'boat',
    'traffic light', 'fire hydrant', 'stop sign', 'parking meter', 'bench', 'bird', 'cat',
    'dog', 'horse', 'sheep', 'cow', 'elephant', 'bear', 'zebra', 'giraffe', 'backpack',
    'umbrella', 'handbag', 'tie', 'suitcase', 'frisbee', 'skis', 'snowboard', 'sports ball',
    'kite', 'baseball bat', 'baseball glove', 'skateboard', 'surfboard', 'tennis racket',
    'bottle', 'wine glass', 'cup', 'fork', 'knife', 'spoon', 'bowl', 'banana', 'apple',
    'sandwich', 'orange', 'broccoli', 'carrot', 'hot dog', 'pizza', 'donut', 'cake', 'chair',
    'couch', 'potted plant', 'bed', 'dining table', 'toilet', 'tv', 'laptop', 'mouse',
    'remote', 'keyboard', 'cell phone', 'microwave', 'oven', 'toaster', 'sink',
    'refrigerator', 'book', 'clock', 'vase', 'scissors', 'teddy bear', 'hair drier',
    'toothbrush',
];

// Pool entry: tracks the Model handle + its readiness state + the
// time each state transition cost.  See
// docs/model-lifecycle-plan-2026-10-03.md Phase 2.a.
//
// States (highest-first):
//   warm             — session bound into a composed guest; infer
//                      hot-path is reachable.
//   device-resident  — session built; ORT collapses this with 'warm'.
//   materialized     — bytes parsed; ORT collapses with 'device-resident'.
//   cached           — bytes resolved into memory, no session yet.
//   remote           — nothing done beyond cache probe.
//
// For ORT-backed capabilities every build above `cached` collapses
// into `warm` since onnxruntime-web materialises + prepares + warms
// in a single `InferenceSession.create()` call.  TVM / ExecuTorch
// (future) will populate the intermediate levels; the state machine
// stays the same.

const _STATE_RANK = {
    'remote': 0,
    'cached': 1,
    'materialized': 2,
    'device-resident': 3,
    'warm': 4,
};

class PoolEntry {
    constructor({ ref, entry, promise, run }) {
        this.ref = ref;
        this.entry = entry;
        this.capability = entry.capability;
        this.promise = promise;
        this.run = run;
        this.state = 'remote';
        this.model = null;
        this.bytes = null;
        this.lastUsedAt = _nowSafe();
        this.loadedAt = null;
    }
    touch() { this.lastUsedAt = _nowSafe(); }
}

function _nowSafe() {
    return (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
}

const _pool = new Map(); // poolKey → PoolEntry

export function knownRefs() {
    return Object.keys(REF_REGISTRY);
}

export function describeRef(ref) {
    return REF_REGISTRY[ref] ?? null;
}

async function _resolveBytes(entry, { run, onProgress }) {
    // Group artifacts by their effective repo.  Most REF entries fetch
    // from one repo (entry.hfRepo); OCR-style refs fan across multiple
    // (each artifact carries its own `repo`), proving the lifecycle
    // facade can also stage composite workloads where the pipeline
    // crosses HF repos (e.g. CRAFT text-detector + TrOCR recognizer).
    const groups = new Map();
    for (const art of entry.artifacts) {
        const repo = art.repo ?? entry.hfRepo;
        if (!groups.has(repo)) groups.set(repo, []);
        groups.get(repo).push(art);
    }

    const probeSpan = metrics.span(run, 'acquire.probe');
    let cached = null;
    try {
        // Probe only the primary repo for the cache-hit heuristic;
        // multi-repo refs count as a hit only when every repo hits,
        // but a conservative "miss" is harmless (we fetch anyway).
        cached = await probeModelInCache({
            namespace: entry.namespace,
            repo: entry.hfRepo ?? groups.keys().next().value,
            revision: entry.modelRef.revision,
            artifacts: groups.get(entry.hfRepo ?? groups.keys().next().value) ?? [],
        });
    } catch { /* probe failures aren't fatal */ }
    probeSpan.end({ cached: cached != null });

    const acquireName = cached ? 'acquire.cache-hit' : 'acquire.remote';
    const acquireSpan = metrics.span(run, acquireName);
    const bytesByRuntime = {};
    let totalBytes = 0;
    for (const [repo, arts] of groups) {
        const res = await fetchModelViaXet({
            namespace: entry.namespace,
            modelRef: entry.modelRef,
            repo,
            revision: entry.modelRef.revision,
            artifacts: arts,
            onProgress: onProgress ?? (() => {}),
        });
        for (const [k, v] of Object.entries(res.bytesByRuntime)) {
            bytesByRuntime[k] = v;
            totalBytes += v?.length ?? 0;
        }
    }
    acquireSpan.end({ totalBytes });
    return bytesByRuntime;
}

// Model handle — holds materialized session + capability dispatcher.
class Model {
    constructor({ ref, entry, run }) {
        this.ref = ref;
        this.capability = entry.capability;
        this._entry = entry;
        this._run = run;
        this._svc = null; // populated when the WIT composition is ready
        this.state = 'remote';
    }
    async _ensure(createFn) {
        if (!this._svc) this._svc = await createFn();
        return this._svc;
    }
}

async function _buildEmbedModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.onnx);
    warmSpan.end({ bytes: bytes.onnx.length });
    const compSpan = metrics.span(run, 'prepare.device');
    const svc = await createEmbedder({
        model: entry.model,
        onnxBytes: bytes.onnx,
        tokenizerBytes: bytes.tokenizer,
    });
    compSpan.end();
    return {
        async embed(text, task = 'document', targetDim) {
            const first = !svc.__firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.embed(text, task, targetDim);
                inferSpan.end({ dim: r.dim });
                svc.__firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

async function _buildNerModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.onnx);
    warmSpan.end({ bytes: bytes.onnx.length });
    const compSpan = metrics.span(run, 'prepare.device');
    const svc = await createNer({
        onnxBytes: bytes.onnx,
        tokenizerBytes: bytes.tokenizer,
    });
    compSpan.end();
    let firstDone = false;
    return {
        async predictEntities(text, labels, options) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.predictEntities(text, labels, options);
                inferSpan.end({ spans: r.length });
                firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

async function _buildDepthModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.onnx);
    warmSpan.end({ bytes: bytes.onnx.length });
    const compSpan = metrics.span(run, 'prepare.device');
    const svc = await createDepthEstimator({ modelBytes: bytes.onnx });
    compSpan.end();
    let firstDone = false;
    return {
        async estimate(imageBytes, imageFormat, options) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.estimate(imageBytes, imageFormat, options);
                inferSpan.end({ width: r.width, height: r.height });
                firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

async function _buildClassifyLiteRtModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    warmSpan.end({ bytes: (bytes.tflite?.length ?? 0) });
    let labels = [];
    if (bytes.labels instanceof Uint8Array) {
        labels = new TextDecoder().decode(bytes.labels).split('\n').map((s) => s.trim()).filter(Boolean);
    }
    let firstDone = false;
    return {
        async classify(imageBytes, imageFormat = 'png', options = {}) {
            if (!(imageBytes instanceof Uint8Array)) {
                throw new TypeError('classifyLiteRt: imageBytes must be a Uint8Array');
            }
            const compSpan = metrics.span(run, firstDone ? 'infer.steady' : 'prepare.device');
            const svc = await createClassifier({
                modelBytes: bytes.tflite,
                imageBytes,
            });
            compSpan.end();
            const inferSpan = metrics.span(run, firstDone ? 'infer.steady' : 'infer.first');
            try {
                const ext = imageFormat === 'jpeg' ? 'jpg' : imageFormat;
                const imagePath = `/inputs/input.${ext}?encoding=image/${imageFormat === 'jpeg' ? 'jpeg' : imageFormat}`;
                const modelPath = '/models/mobilenet.tflite?encoding=tensorflowlite';
                const result = await svc.classify(imagePath, modelPath);
                inferSpan.end({ argmax: result?.argmax });
                firstDone = true;
                const topLabel = (result?.argmax != null && labels[result.argmax]) ? labels[result.argmax] : null;
                return { ...result, label: topLabel, labels };
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

async function _buildSam2Model(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.vision_encoder);
    await warmupSession(bytes.mask_decoder);
    warmSpan.end({
        bytes: (bytes.vision_encoder?.length ?? 0) + (bytes.mask_decoder?.length ?? 0),
    });
    const compSpan = metrics.span(run, 'prepare.device');
    // segment-sam2-component dispatches on encoder shape — the
    // diffusionstudio shape (multi-scale feats0/1/2) rides the same
    // facade entry; the component picks SamVariant::DiffusionStudio
    // from the encoder schema at inf::load time.
    const svc = await createSam2Segmenter({
        encoderBytes: bytes.vision_encoder,
        decoderBytes: bytes.mask_decoder,
    });
    compSpan.end();
    let firstDone = false;
    return {
        async segment(imageBytes, imageFormat, options) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.segment(imageBytes, imageFormat, options);
                inferSpan.end({ masks: r.length });
                firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

async function _buildFlowModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.onnx);
    warmSpan.end({ bytes: bytes.onnx.length });
    const compSpan = metrics.span(run, 'prepare.device');
    const svc = await createFlowEstimator({ modelBytes: bytes.onnx });
    compSpan.end();
    let firstDone = false;
    return {
        async estimate(frameA, formatA, frameB, formatB) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.estimate(frameA, formatA, frameB, formatB);
                inferSpan.end({ w: r.width, h: r.height });
                firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

async function _buildOcrModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.craft);
    await warmupSession(bytes.encoder);
    await warmupSession(bytes.decoder);
    warmSpan.end({
        bytes: (bytes.craft?.length ?? 0) + (bytes.encoder?.length ?? 0) + (bytes.decoder?.length ?? 0),
    });
    const compSpan = metrics.span(run, 'prepare.device');
    const svc = await createOcr({
        craftBytes: bytes.craft,
        trocrEncoderBytes: bytes.encoder,
        trocrDecoderBytes: bytes.decoder,
        tokenizerBytes: bytes.tokenizer,
        preprocessorBytes: bytes.preprocessor,
        generationBytes: bytes.generation,
    });
    compSpan.end();
    let firstDone = false;
    return {
        async detect(imageBytes, imageFormat, options) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.detect(imageBytes, imageFormat, options);
                inferSpan.end({ regions: r.length });
                firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

async function _buildTrackModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.onnx);
    warmSpan.end({ bytes: bytes.onnx.length });
    const compSpan = metrics.span(run, 'prepare.device');
    const svc = await createTracker({
        modelBytes: bytes.onnx,
        modelName: entry.modelName ?? 'yolov8n',
    });
    compSpan.end();
    let firstDone = false;
    return {
        async reset() { return svc.reset(); },
        async push(imageBytes, imageFormat, options) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.push(imageBytes, imageFormat, options);
                inferSpan.end({ tracks: r.length });
                firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

// Map a REF_REGISTRY `backend` tag to the matching composed artifact +
// bindings pair.  Keeps the panel layer agnostic — the ref chooses the
// backend, not the panel.
const _GENERATE_BACKENDS = {
    'smollm': {
        composedUrl: '/runtime/generate-smollm.wit-composed.wasm',
        bindings: generateSmolLmBindings,
    },
    'via-mock': {
        composedUrl: '/runtime/generate-via-mock.wit-composed.wasm',
        bindings: generateViaMockBindings,
    },
    'via-scripted': {
        composedUrl: '/runtime/generate-via-scripted.wit-composed.wasm',
        bindings: generateViaScriptedBindings,
    },
    'via-t5': {
        composedUrl: '/runtime/generate-via-t5.wit-composed.wasm',
        bindings: generateViaT5Bindings,
        needsOnnx: true,
        preopens: ({ encoder, decoder, decoderWithPast }) => [{
            label: '/models/t5',
            files: new Map([
                ['encoder_model.onnx', encoder],
                ['decoder_model.onnx', decoder],
                ['decoder_with_past_model.onnx', decoderWithPast],
            ]),
        }],
    },
    'via-openai-remote': {
        composedUrl: '/runtime/generate-via-openai-remote.wit-composed.wasm',
        bindings: generateViaOpenAIRemoteBindings,
        // Env vars the openai-remote satisfier reads: OPENAI_API_BASE,
        // OPENAI_API_KEY, OPENAI_MODEL.  Panel wires these through
        // the generator's `env` option (future facade extension).
    },
    'via-ggml-webgpu': {
        composedUrl: '/runtime/generate-via-ggml-webgpu.wit-composed.wasm',
        bindings: generateViaGgmlWebgpuBindings,
        // Imports cognition:ggml-webgpu-consumer/backend — the browser-
        // side JS lane at web/src/runtime/ggml-webgpu-lane.js satisfies
        // this (per memory [[ggml-webgpu-wit-export-shipped-2026-09-22]]).
        // User supplies GGUF bytes via modelBytes; staged into
        // /models/ggml/model.gguf.
        needsOnnx: false,
        preopens: ({ gguf }) => [{
            label: '/models/ggml',
            files: new Map([['model.gguf', gguf]]),
        }],
    },
    'needle-text': {
        // Cactus Compute Needle 3 — text completion via their shipped
        // `cactus:needle/engine@3.0.0` wasm-component (4.25 MB Apache-2.0,
        // from HF `Cactus-Compute/needle3/wasm-component/`).  Composed
        // 8.7 MB artifact; preopens the fetched `needle3.cact` at
        // /models/needle3/needle3.cact so the semantic bridge's lazy
        // ensure_loaded() reads it on first generate.
        composedUrl: '/runtime/needle-text.wit-composed.wasm',
        bindings: needleTextBindings,
        needsOnnx: false,
        preopens: ({ cact }) => [{
            label: '/models/needle3',
            files: new Map([['needle3.cact', cact]]),
        }],
    },
};

async function _buildGenerateModel(entry, bytes, run, options = {}) {
    const compSpan = metrics.span(run, 'prepare.device');
    const backend = _GENERATE_BACKENDS[entry.backend ?? 'smollm'];
    if (!backend) {
        throw new Error(`cognition.generate: unknown backend '${entry.backend}'`);
    }
    // Backend-specific extra impls — real-weight backends (via-t5)
    // stage ONNX files into OPFS; mock/scripted/smollm need neither.
    const extraImpls = {};
    if (backend.needsOnnx) {
        extraImpls['host:onnx-runtime/runtime@0.1.0'] = makeOnnxImpls();
    }
    if (backend.preopens) {
        extraImpls['wasmos:browser/opfs@0.1.0'] = makeMemoryOpfsImpls({
            preopens: backend.preopens(bytes),
        });
    }
    const svc = await createGenerator({
        label: `generate-${entry.backend ?? 'smollm'}-${entry.modelRef?.name ?? 'anon'}`,
        composedUrl: backend.composedUrl,
        bindings: backend.bindings,
        extraImpls,
        env: options.env ?? {},
    });
    compSpan.end();
    let firstDone = false;
    return {
        async generate(prompt, options) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.generate(prompt, options);
                inferSpan.end({ chars: r.text.length });
                firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
        async embed(text) {
            return svc.embed(text);
        },
    };
}

async function _buildTranscribeModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.encoder);
    await warmupSession(bytes.decoder);
    warmSpan.end({ encoderBytes: bytes.encoder.length, decoderBytes: bytes.decoder.length });

    const compSpan = metrics.span(run, 'prepare.device');
    const svc = await createTranscriber({
        encoderBytes: bytes.encoder,
        decoderBytes: bytes.decoder,
        tokenizerBytes: bytes.tokenizer,
        preprocessorBytes: bytes.preprocessor,
        generationBytes: bytes.generation,
    });
    compSpan.end();

    let firstDone = false;
    return {
        async transcribe(samples, opts) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.transcribe(samples, opts);
                inferSpan.end({ chars: r.text?.length ?? 0 });
                firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

async function _buildViTModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.onnx);
    warmSpan.end({ bytes: bytes.onnx.length });

    // config.json carries the id2label table; parse once panel-side.
    let id2label = null;
    try {
        const txt = new TextDecoder('utf-8').decode(bytes.config);
        const cfg = JSON.parse(txt);
        id2label = cfg.id2label ?? null;
    } catch { /* non-fatal — labels fall back to raw ids */ }

    const compSpan = metrics.span(run, 'prepare.device');
    const svc = await createViTClassifier({ modelBytes: bytes.onnx });
    compSpan.end();

    let firstDone = false;
    return {
        id2label,
        async classify(pixelData, height, width, options) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.classify(pixelData, height, width, options);
                inferSpan.end({ classes: r.length });
                firstDone = true;
                return r.map((cs) => ({
                    labelId: cs.labelId ?? cs.label_id,
                    label: id2label?.[cs.labelId ?? cs.label_id] ?? `class ${cs.labelId ?? cs.label_id}`,
                    score: cs.score,
                }));
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

async function _buildSegmentModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.onnx);
    warmSpan.end({ bytes: bytes.onnx.length });
    const compSpan = metrics.span(run, 'prepare.device');
    // segment-component reads /models/segment/model.onnx via wasi:fs;
    // createSegmenter boots the composed guest and relies on
    // makeOnnxImpls's SHA-keyed warm cache to short-circuit the
    // session.load call from inside the guest.
    const svc = await createSegmenter({ modelBytes: bytes.onnx });
    compSpan.end();

    // WARM transition — the state ladder's top rung
    // (docs/model-lifecycle-plan-2026-10-03.md).  ORT compiles its
    // graph / warms shaders on the first inference regardless of
    // when it happens; running a prime-the-pump inference during
    // load shifts that cost here instead of hitting the user's
    // first click.  Dummy input is a 64×64 solid-color PNG — small
    // enough that preprocessing is cheap, large enough that
    // SegFormer's preprocess resize to 512×512 lands normally.
    const primeSpan = metrics.span(run, 'prepare.warm');
    try {
        const dummy = await _makePrimePng(64);
        await svc.segment(dummy, 'png', {
            prompts: [],
            maskFormat: 'bitmap',
            scoreThreshold: 0.99, // keep output small
        });
        primeSpan.end({ ok: true });
    } catch (e) {
        primeSpan.end({ error: String(e?.message ?? e) });
        // Non-fatal — the real inference will still work.
    }

    let firstDone = false;
    return {
        async segment(imageBytes, imageFormat, options) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.segment(imageBytes, imageFormat, options);
                inferSpan.end({ masks: r.length });
                firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

async function _makePrimePng(size) {
    const canvas = new OffscreenCanvas(size, size);
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = '#808080';
    ctx.fillRect(0, 0, size, size);
    const blob = await canvas.convertToBlob({ type: 'image/png' });
    return new Uint8Array(await blob.arrayBuffer());
}

async function _buildDetectModel(entry, bytes, run) {
    const warmSpan = metrics.span(run, 'materialize.session-build');
    await warmupSession(bytes.onnx);
    warmSpan.end({ bytes: bytes.onnx.length });
    const labels = entry.labels === 'coco80' ? COCO_80 : (entry.labels ?? []);
    const labelsBytes = new TextEncoder().encode(JSON.stringify(labels));
    const compSpan = metrics.span(run, 'prepare.device');
    const svc = await createDetector({
        onnxBytes: bytes.onnx,
        labelsBytes,
        modelName: entry.modelName ?? 'yolov8n',
        composedUrl: entry.composedUrl ?? '/runtime/detect.wit-composed.wasm',
        staging: entry.staging ?? 'artifact-service',
    });
    compSpan.end();
    const primeSpan = metrics.span(run, 'prepare.warm');
    try {
        const dummy = await _makePrimePng(64);
        await svc.detect(dummy, 'png', { confidenceThreshold: 0.99, iouThreshold: 0.7 });
        primeSpan.end({ ok: true });
    } catch (e) {
        primeSpan.end({ error: String(e?.message ?? e) });
    }
    let firstDone = false;
    return {
        async detect(imageBytes, imageFormat, options) {
            const first = !firstDone;
            const inferSpan = metrics.span(run, first ? 'infer.first' : 'infer.steady');
            try {
                const r = await svc.detect(imageBytes, imageFormat, options);
                inferSpan.end({ detections: r.length });
                firstDone = true;
                return r;
            } catch (e) {
                inferSpan.end({ error: String(e?.message ?? e) });
                throw e;
            }
        },
    };
}

/**
 * Load a model by reference.  Walks REMOTE → CACHED → MATERIALIZED →
 * DEVICE_RESIDENT itself; returns a `Model` handle with
 * capability-specific methods.
 *
 * @param {string | {ref: string, onProgress?: (p: any) => void}} refOrOpts
 * @returns {Promise<{capability: string, ref: string, [key: string]: Function}>}
 */
export async function load(refOrOpts) {
    const opts = typeof refOrOpts === 'string' ? { ref: refOrOpts } : (refOrOpts ?? {});
    const { ref, onProgress, env } = opts;
    if (!ref) throw new TypeError('cognition.load: pass a ref string or {ref, onProgress?}');
    const entry = REF_REGISTRY[ref];
    if (!entry) {
        throw new Error(
            `cognition.load: unknown ref '${ref}' (known: ${Object.keys(REF_REGISTRY).join(', ')})`,
        );
    }
    const poolKey = `${entry.capability}:${ref}`;
    const existing = _pool.get(poolKey);
    if (existing) {
        existing.touch();
        return existing.promise;
    }
    // Phase 3.b: on first load, set up GPUDevice.lost watch (idempotent).
    _setupGpuDeviceLostWatch();
    const run = metrics.startRun({ ref, capability: entry.capability });
    const poolEntry = new PoolEntry({ ref, entry, promise: null, run });
    const promise = (async () => {
        try {
            // Skip acquire for weightless capabilities (mock/scripted
            // text-generation shells have no HF artifacts).
            const bytes = (entry.artifacts && entry.artifacts.length > 0)
                ? await _resolveBytes(entry, { run, onProgress })
                : {};
            poolEntry.state = 'cached';
            poolEntry.bytes = bytes;
            let model;
            switch (entry.capability) {
                case 'embed':
                    model = await _buildEmbedModel(entry, bytes, run);
                    break;
                case 'ner':
                    model = await _buildNerModel(entry, bytes, run);
                    break;
                case 'detect':
                    model = await _buildDetectModel(entry, bytes, run);
                    break;
                case 'segment':
                    model = await _buildSegmentModel(entry, bytes, run);
                    break;
                case 'classify-vit':
                    model = await _buildViTModel(entry, bytes, run);
                    break;
                case 'transcribe':
                    model = await _buildTranscribeModel(entry, bytes, run);
                    break;
                case 'generate':
                    model = await _buildGenerateModel(entry, bytes, run, { env });
                    break;
                case 'depth':
                    model = await _buildDepthModel(entry, bytes, run);
                    break;
                case 'track':
                    model = await _buildTrackModel(entry, bytes, run);
                    break;
                case 'ocr':
                    model = await _buildOcrModel(entry, bytes, run);
                    break;
                case 'classify-litert':
                    model = await _buildClassifyLiteRtModel(entry, bytes, run);
                    break;
                case 'flow':
                    model = await _buildFlowModel(entry, bytes, run);
                    break;
                case 'segment-sam2':
                    model = await _buildSam2Model(entry, bytes, run);
                    break;
                case 'matte':
                case 'upscale':
                case 'zero-shot-image-classify':
                case 'rerank':
                case 'face-detect':
                case 'face-landmark':
                case 'pose-landmark':
                case 'caption':
                case 'zero-shot-text-classify':
                case 'sentiment':
                case 'qa':
                case 'fill-mask':
                case 'audio-classify':
                case 'colorize':
                case 'zero-shot-detect':
                case 'document-layout':
                case 'face-embed':
                case 'whistle':
                case 'needle-vlm':
                case 'needle-tool-call':
                case 'vela2-decide':
                    model = await _buildNewCapabilityModel(entry, bytes, run);
                    break;
                default:
                    throw new Error(`cognition.load: capability '${entry.capability}' not wired yet`);
            }
            model.ref = ref;
            model.capability = entry.capability;
            model.state = 'warm';
            model._poolEntry = poolEntry;
            poolEntry.state = 'warm';
            poolEntry.model = model;
            poolEntry.loadedAt = _nowSafe();
            metrics.endRun(run);
            _maybeEnforceCapacity();
            return model;
        } catch (e) {
            metrics.endRun(run);
            _pool.delete(poolKey); // allow retry
            throw e;
        }
    })();
    poolEntry.promise = promise;
    _pool.set(poolKey, poolEntry);
    return promise;
}

/**
 * Climb the readiness ladder to at least `level` for `ref` without
 * forcing an inference.  Useful for prewarming on page navigation
 * ("the user is about to open the detect tab; start fetching").
 *
 *   await cognition.pool.ensure('salim4n/yolov8n-detect-onnx',
 *                               { level: 'cached' });
 */
async function ensure(ref, { level = 'warm' } = {}) {
    const target = _STATE_RANK[level];
    if (target == null) throw new TypeError(`pool.ensure: unknown level '${level}'`);
    // For now (ORT backend) 'cached' is the only level below 'warm'
    // that doesn't require the full load.  Running `cognition.load`
    // always lands us at 'warm' because ORT collapses the ladder.
    if (level === 'cached') {
        const entry = REF_REGISTRY[ref];
        if (!entry) throw new Error(`pool.ensure: unknown ref '${ref}'`);
        const poolKey = `${entry.capability}:${ref}`;
        if (_pool.has(poolKey)) {
            const e = _pool.get(poolKey);
            e.touch();
            return e;
        }
        const run = metrics.startRun({ ref, capability: entry.capability });
        const bytes = await _resolveBytes(entry, { run });
        metrics.endRun(run);
        const e = new PoolEntry({ ref, entry, promise: Promise.resolve(null), run });
        e.state = 'cached';
        e.bytes = bytes;
        _pool.set(poolKey, e);
        return e;
    }
    return load(ref);
}

/**
 * Fire-and-forget prewarming hooks.  Called on page navigation to
 * optimistically fetch bytes / build sessions before the user clicks
 * "Load".  Errors are swallowed — a prewarm failure must not break
 * subsequent explicit `cognition.load(ref)` calls.
 *
 *   cognition.hint('Xenova/bge-small-en-v1.5');     // CACHED
 *   cognition.preload('Xenova/vit-base-patch16-224'); // WARM
 */
export function hint(ref) {
    const entry = REF_REGISTRY[ref];
    if (!entry) return;
    ensure(ref, { level: 'cached' }).catch((e) => {
        console.debug(`[cognition] hint(${ref}) failed (non-fatal):`, e?.message ?? e);
    });
}

export function preload(ref) {
    const entry = REF_REGISTRY[ref];
    if (!entry) return;
    load(ref).catch((e) => {
        console.debug(`[cognition] preload(${ref}) failed (non-fatal):`, e?.message ?? e);
    });
}

export function evict(ref) {
    for (const key of Array.from(_pool.keys())) {
        if (key.endsWith(`:${ref}`)) _pool.delete(key);
    }
}

// --- Phase 3: capacity + memory-pressure response ------------------
//
// Soft cap: evict LRU entries when either (a) explicit `maxEntries`
// exceeded, or (b) `navigator.storage.estimate()` reports <256 MiB
// free from quota.  Hard eviction on `GPUDevice.lost` is backend-
// specific — ORT's session rebuild from bytes is cheap enough that we
// drop every entry and let callers re-load.
//
// Phase 3.b additions: GPUDevice.lost listener + navigator.deviceMemory
// adaptive sizing.  Both are best-effort — browsers that don't expose
// them fall through to the defaults.

// `navigator.deviceMemory` is an integer approximating RAM GiB clamped
// to {0.25, 0.5, 1, 2, 4, 8}.  Pool cap scales linearly: 8 entries at
// 4 GiB (the common desktop plateau), 4 at 2 GiB, 2 at 1 GiB or below.
function _sizePoolFromDeviceMemory() {
    try {
        if (typeof navigator === 'undefined') return 8;
        const gib = navigator.deviceMemory;
        if (typeof gib !== 'number' || !isFinite(gib) || gib <= 0) return 8;
        if (gib >= 4) return 8;
        if (gib >= 2) return 4;
        return 2;
    } catch { return 8; }
}

let _maxEntries = _sizePoolFromDeviceMemory();
let _pressureThresholdBytes = 256 * 1024 * 1024;

// GPUDevice.lost: when the WebGPU device drops (OS pressure, driver
// crash, extension-event-induced reset), every pool entry whose session
// held device-side resources is stale.  ORT rebuilds its own session
// on next load; we just clear the pool so callers reload fresh.
let _gpuWatchSetup = false;
let _gpuLostListeners = new Set();
export function onGpuDeviceLost(fn) {
    _gpuLostListeners.add(fn);
    return () => _gpuLostListeners.delete(fn);
}

async function _setupGpuDeviceLostWatch() {
    if (_gpuWatchSetup) return;
    _gpuWatchSetup = true;
    try {
        if (typeof navigator === 'undefined' || !navigator.gpu) return;
        const adapter = await navigator.gpu.requestAdapter();
        if (!adapter) return;
        const device = await adapter.requestDevice();
        if (!device) return;
        // Fire-and-forget: the `lost` promise resolves exactly once.
        device.lost.then((info) => {
            console.warn('[cognition] GPUDevice.lost — clearing pool', info.reason, info.message);
            _pool.clear();
            for (const fn of _gpuLostListeners) {
                try { fn(info); } catch (e) { console.warn('onGpuDeviceLost listener threw', e); }
            }
            _gpuWatchSetup = false; // allow re-setup after a hot swap
        }).catch(() => { /* no-op */ });
    } catch (e) {
        // Non-fatal: WebGPU unavailable, blocked, or racing with ORT.
        _gpuWatchSetup = false;
        console.debug('[cognition] GPU watch setup skipped:', e?.message ?? e);
    }
}

function _entriesOldestFirst() {
    const all = Array.from(_pool.values());
    all.sort((a, b) => a.lastUsedAt - b.lastUsedAt);
    return all;
}

function _poolKeyFor(entry) {
    return `${entry.capability}:${entry.ref}`;
}

async function _maybeEnforceCapacity() {
    while (_pool.size > _maxEntries) {
        const oldest = _entriesOldestFirst()[0];
        if (!oldest) break;
        _pool.delete(_poolKeyFor(oldest));
    }
    // Soft storage check.  Browsers vary — treat failure as "no info".
    try {
        if (typeof navigator !== 'undefined' && navigator.storage?.estimate) {
            const est = await navigator.storage.estimate();
            const free = (est.quota ?? Infinity) - (est.usage ?? 0);
            if (free < _pressureThresholdBytes) {
                const oldest = _entriesOldestFirst()[0];
                if (oldest) _pool.delete(_poolKeyFor(oldest));
            }
        }
    } catch { /* best-effort */ }
}

export const pool = {
    size: () => _pool.size,
    refs: () => Array.from(_pool.keys()),
    entries: () => Array.from(_pool.values()).map((e) => ({
        ref: e.ref,
        capability: e.capability,
        state: e.state,
        lastUsedAt: e.lastUsedAt,
        loadedAt: e.loadedAt,
        bytesSize: e.bytes
            ? Object.values(e.bytes).reduce((n, b) => n + (b?.length ?? 0), 0)
            : null,
    })),
    ensure,
    evict,
    clear: () => _pool.clear(),
    setMaxEntries: (n) => { _maxEntries = n; _maybeEnforceCapacity(); },
    setPressureThresholdBytes: (n) => { _pressureThresholdBytes = n; },
    // Phase 3.b signals surfaced to the UI.
    deviceMemoryGiB: () => (typeof navigator !== 'undefined' ? navigator.deviceMemory ?? null : null),
    onGpuDeviceLost,
};

// Scaffold builder for the eight new capabilities landed in
// docs/new-capabilities-plan-2026-10-04.md.  Each one's semantic
// crate compiles clean on wasm32-wasip1; the browser-side composed
// artifact (via wasmos-compose) lands with the next pass.  Until
// the composed `.wasm` is staged under `web/public/runtime/`, the
// facade returns a Model handle whose capability-method surfaces a
// clear `composed-artifact-pending` error with the plan reference.
//
// This keeps the ref lifecycle (acquire → cache → materialise) and
// metrics plumbing working end-to-end for the new capabilities even
// before the composition completes, so UI panels can wire against
// cognition.load({ref}) and surface meaningful progress messages.
async function _buildNewCapabilityModel(entry, bytes, run) {
    const compSpan = metrics.span(run, 'prepare.device');
    const composedUrl = entry.composedUrl;
    let composedOk = false;
    try {
        if (composedUrl) {
            const probe = await fetch(composedUrl, { method: 'HEAD' });
            composedOk = probe.ok;
        }
    } catch { /* probing is best-effort */ }
    compSpan.end({ composedUrl, composedOk });

    // Surface a helpful error if a caller tries to actually invoke
    // the capability before the composed artifact is built.  Each
    // method shape mirrors the WIT interface; the error carries the
    // plan reference so operators can find next steps.
    const pending = (methodName) => async () => {
        if (composedOk) {
            throw new Error(
                `cognition.load({ref: '${entry.hfRepo ?? entry.namespace}'}): composed artifact at ${composedUrl} ` +
                `exists but no wit-bindgen runtime-guest.mjs is wired yet. ` +
                `See docs/new-capabilities-plan-2026-10-04.md for the dispatch recipe.`
            );
        }
        throw new Error(
            `cognition.load({ref: '${entry.hfRepo ?? entry.namespace}'}).${methodName}: ` +
            `composed artifact pending at ${composedUrl ?? '<unset>'}. ` +
            `Crate compiles on wasm32-wasip1; wasmos-compose + wit-js-bindgen pass is next. ` +
            `See docs/new-capabilities-plan-2026-10-04.md.`
        );
    };
    // Methods per capability — matches each WIT's exported function.
    const perCap = {
        'matte':                      ['extractForeground'],
        'upscale':                    ['upscale'],
        'zero-shot-image-classify':   ['classify'],
        'rerank':                     ['rerank'],
        'face-detect':                ['detect'],
        'face-landmark':              ['detectFaces'],
        'pose-landmark':              ['detectPoses'],
        'caption':                    ['describe'],
        // Second-batch (2026-10-04).
        'zero-shot-text-classify':    ['classify'],
        'sentiment':                  ['analyze'],
        'qa':                         ['ask'],
        'fill-mask':                  ['fill'],
        'audio-classify':             ['classify'],
        // Third-batch Tier T (2026-10-04).
        'colorize':                   ['colorize'],
        'zero-shot-detect':           ['detect'],
        'document-layout':            ['analyze'],
        'face-embed':                 ['embed'],
        // Whistle (2026-10-09).
        'whistle':                    ['transcribe', 'embedSpeech'],
        'needle-vlm':                 ['describe'],
        'needle-tool-call':           ['call', 'callFromAudio'],
        // Vela 2.0 (2026-10-09) — semantic-routing / decision model.
        'vela2-decide':               ['choice', 'noul', 'set', 'score', 'span', 'batch', 'batchStream'],
    };
    const handle = {
        ref: entry.hfRepo,
        capability: entry.capability,
        composedUrl,
        composedOk,
        bytesByRuntime: bytes,
    };
    for (const m of perCap[entry.capability] ?? []) {
        handle[m] = pending(m);
    }
    return handle;
}

// Capability-specific facade helpers.  Each delegates through the
// Model handle returned by `cognition.load({ref})`.  Callers that
// already hold a loaded handle may invoke `model.<method>(...)`
// directly; these helpers accept a ref string and lazily load.
async function extractForeground(input, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'briaai/RMBG-1.4' });
    return model.extractForeground(input, options);
}

async function upscaleImage(input, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'Xenova/swin2sr-classical-sr-x2-64' });
    return model.upscale(input, options);
}

async function zeroShotImageClassify(input, labels, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'Xenova/clip-vit-base-patch32' });
    return model.classify(input, labels, options);
}

async function rerank(query, docs, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'BAAI/bge-reranker-base' });
    return model.rerank(query, docs, options);
}

async function detectFaces(input, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'Xenova/retinaface-resnet50' });
    return model.detect(input, options);
}

async function faceMesh(input, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'cognition://face-landmark/mediapipe' });
    return model.detectFaces(input, options);
}

async function poseLandmark(input, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'cognition://pose-landmark/movenet' });
    return model.detectPoses(input, options);
}

async function caption(input, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'nlpconnect/vit-gpt2-image-captioning' });
    return model.describe(input, options);
}

// --- second-batch helpers (2026-10-04) ---
async function zeroShotTextClassify(text, labels, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'Xenova/bart-large-mnli' });
    return model.classify(text, labels, options);
}

async function sentiment(text, modelRef) {
    const model = await load({ ref: modelRef ?? 'Xenova/distilbert-base-uncased-finetuned-sst-2-english' });
    return model.analyze(text);
}

async function qa(question, context, modelRef) {
    const model = await load({ ref: modelRef ?? 'Xenova/distilbert-base-cased-distilled-squad' });
    return model.ask(question, context);
}

async function fillMask(text, modelRef, topK) {
    const model = await load({ ref: modelRef ?? 'Xenova/bert-base-uncased' });
    return model.fill(text, topK);
}

async function audioClassify(pcm, sampleRate, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'cognition://audio-classify/yamnet' });
    return model.classify(pcm, sampleRate, options);
}

// --- third-batch (2026-10-04) ------------------------------------
//
// Tier U facades — zero new infrastructure.  Each is a thin composed
// pipeline over already-shipped capabilities.

/// Grammatical error correction via the T5 lane with instruction
/// prefix.  T5-base supports the "grammar: " preset from C4-200M.
async function correctGrammar(model, text) {
    if (!model || typeof model.generate !== 'function') {
        throw new TypeError('cognition.correctGrammar: model must be a loaded generate model');
    }
    if (typeof text !== 'string' || !text.length) {
        throw new TypeError('cognition.correctGrammar: text must be a non-empty string');
    }
    const r = await model.generate(`grammar: ${text}`, {
        maxTokens: Math.max(64, text.length),
        temperature: 0.0,
        topP: 1.0,
        stopSequences: [],
    });
    return r.text;
}

/// Cosine similarity between two vectors (assumed L2-normalized).
function _cosine(a, b) {
    if (!a || !b || a.length !== b.length) return 0;
    let dot = 0;
    for (let i = 0; i < a.length; i++) dot += a[i] * b[i];
    return dot;
}

/// L2-normalize an embedding vector in place.
function _normalize(v) {
    let n = 0;
    for (const x of v) n += x * x;
    n = Math.sqrt(n);
    if (n > 0) for (let i = 0; i < v.length; i++) v[i] /= n;
    return v;
}

/// Text corpus search — embed each doc, embed the query, cosine-rank.
/// `embedder` is a loaded embed model (from cognition.load against an
/// embed ref).  Returns a sorted array of {index, score, text}.
async function textSearch(embedder, query, docs, { task = 'query', topK } = {}) {
    if (!embedder || typeof embedder.embed !== 'function') {
        throw new TypeError('cognition.textSearch: embedder must be a loaded embed model');
    }
    if (typeof query !== 'string' || !query.length) {
        throw new TypeError('cognition.textSearch: query must be a non-empty string');
    }
    if (!Array.isArray(docs) || docs.length === 0) {
        throw new TypeError('cognition.textSearch: docs must be a non-empty array');
    }
    const q_r = await embedder.embed(query, 'query');
    const q = _normalize(Array.from(q_r.values ?? q_r.vector ?? q_r));
    const results = [];
    for (let i = 0; i < docs.length; i++) {
        const d_r = await embedder.embed(docs[i], 'document');
        const d = _normalize(Array.from(d_r.values ?? d_r.vector ?? d_r));
        results.push({ index: i, score: _cosine(q, d), text: docs[i] });
    }
    results.sort((a, b) => b.score - a.score);
    return topK ? results.slice(0, topK) : results;
}

/// Image corpus search over CLIP — accepts a query that's either an
/// image (same shape the vision encoder consumes) or a text label
/// (goes through the text encoder) and ranks the image corpus.
async function imageSearch(clipModel, query, imageCorpus, { topK, mode = 'auto' } = {}) {
    if (!clipModel || typeof clipModel.classify !== 'function') {
        throw new TypeError('cognition.imageSearch: clipModel must be loaded (Xenova/clip-vit-base-patch32)');
    }
    // CLIP's model.classify runs vision + text embedding internally
    // and reports softmax scores over a label list.  For a corpus
    // search, we flip the shape: for each corpus image, run classify
    // against the single query label, and read the entailment score.
    const isTextQuery = typeof query === 'string' || mode === 'text';
    const results = [];
    if (isTextQuery) {
        const label = String(query);
        for (let i = 0; i < imageCorpus.length; i++) {
            const scored = await clipModel.classify(imageCorpus[i], [label], {});
            const score = scored.length > 0 ? scored[0].score : 0;
            results.push({ index: i, score, label });
        }
    } else {
        throw new Error('cognition.imageSearch: image-query mode requires a dedicated vision-encoder pathway, not yet shipped');
    }
    results.sort((a, b) => b.score - a.score);
    return topK ? results.slice(0, topK) : results;
}

// Tier T facades — new WIT, delegate through model handle.
async function colorizeImage(input, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'onnx-community/ddcolor-paper-tiny' });
    return model.colorize(input, options);
}

async function zeroShotDetect(input, labels, modelRef, options) {
    const model = await load({ ref: modelRef ?? 'Xenova/owlv2-base-patch16-ensemble' });
    return model.detect(input, labels, options);
}

async function documentLayout(input, modelRef) {
    const model = await load({ ref: modelRef ?? 'Xenova/layoutlmv3-base' });
    return model.analyze(input);
}

async function faceEmbed(input, modelRef) {
    const model = await load({ ref: modelRef ?? 'Xenova/facenet-pytorch-vggface2' });
    return model.embed(input);
}

// Whistle (Cactus Compute) — see docs/whistle-integration-plan-2026-10-09.md.
async function whistleTranscribe(audio, { language, keywords, wordTimestamps, audioDepth, modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'Cactus-Compute/whistle' });
    return model.transcribe(audio, { language, keywords, wordTimestamps, audioDepth });
}

async function whistleEmbedSpeech(audio, { modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'Cactus-Compute/whistle' });
    return model.embedSpeech(audio);
}

// Needle VLM — image → caption via host:cactus-engine.
// Lane blocked on kernel port at ~/git/cactus-wasm/wasip2-port.
async function needleVlmDescribe(image, { modelRef, maxLength } = {}) {
    const model = await load({ ref: modelRef ?? 'cognition://needle-vlm/needle3' });
    return model.describe(image, { maxLength });
}

// Needle tool-call — text/audio → structured function_calls JSON.
// Lane blocked on kernel port.
async function needleToolCall(input, toolsJson, { modelRef, systemPrompt, maxNewTokens = 256 } = {}) {
    const model = await load({ ref: modelRef ?? 'cognition://needle-tool-call/needle3' });
    return model.call(input, { toolsJson }, { maxNewTokens, systemPrompt });
}

async function needleToolCallFromAudio(audio, toolsJson, { modelRef, systemPrompt, maxNewTokens = 256 } = {}) {
    const model = await load({ ref: modelRef ?? 'cognition://needle-tool-call/needle3' });
    const pcm = (audio && audio.samples) ? audio.samples : audio;
    return model.callFromAudio(pcm, { toolsJson }, { maxNewTokens, systemPrompt });
}

// Needle text completion (Cactus Compute `cactus:needle/engine`) —
// see docs/whistle-integration-plan-2026-10-09.md status footer.
async function needleGenerate(prompt, { maxTokens = 128, modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'Cactus-Compute/needle3' });
    return model.generate(prompt, { maxTokens });
}

async function needleEmbed(text, { modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'Cactus-Compute/needle3' });
    return model.embed(text);
}

// Vela 2.0 — semantic-routing / decision-model facade helpers
// (docs/vela2-integration-plan-2026-10-09.md).
//
// `state`: { request?, context?, answer? }
// `labels`: [{ key, description }, …]
// `over`:   "request" | "context" | "answer"
/// Every per-verb helper takes an optional `temperature` to
/// override the shipped `calibration.json` default for its qtype.
/// `null` or omitted → use the calibration default.
async function vela2Choice(state, instructions, labels, {
    over = 'request', temperature = null, modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'vllm-sr/Vela-2.0-0.3B' });
    return model.choice(state, instructions, over, labels, temperature);
}

async function vela2Noul(state, instructions, {
    over = 'request', temperature = null, modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'vllm-sr/Vela-2.0-0.3B' });
    return model.noul(state, instructions, over, temperature);
}

async function vela2Set(state, instructions, labels, {
    over = 'request', threshold = null, temperature = null, modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'vllm-sr/Vela-2.0-0.3B' });
    return model.set(state, instructions, over, labels, threshold, temperature);
}

async function vela2Score(state, instructions, levels, {
    over = 'request', temperature = null, modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'vllm-sr/Vela-2.0-0.3B' });
    return model.score(state, instructions, over, levels, temperature);
}

async function vela2Span(state, instructions, labels, {
    over = 'request', threshold = null, temperature = null, modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'vllm-sr/Vela-2.0-0.3B' });
    return model.span(state, instructions, over, labels, threshold, temperature);
}

/// Multi-question batching — N questions share one state + one
/// forward pass.  Phase 2a: only opt-head questions (choice,
/// noul, set, score); mixing Span is a future slice.  All
/// questions must share the same `over` field.
///
/// `questions` is a list of `{ kind, instructions, over, labels?,
/// threshold? }`.  For `noul` the labels field is ignored; for
/// `score` pass level names as labels with empty descriptions.
///
/// Returns a parallel list of `{ tag: 'choice'|'noul'|'set'|
/// 'score', val: … }` objects — the WIT variant representation.
async function vela2Batch(state, questions, { modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'vllm-sr/Vela-2.0-0.3B' });
    return model.batch(state, questions);
}

/// Streaming variant of `vela2Batch` — returns an async
/// iterator over the per-question answers.  The forward pass
/// runs once eagerly (vela2's 0.3B is sub-100ms); the caller
/// gets to process + render each answer as it's pulled.
async function* vela2BatchStream(state, questions, { modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'vllm-sr/Vela-2.0-0.3B' });
    const iter = model.batchStream(state, questions);
    try {
        for (;;) {
            const next = iter.next();
            if (next == null || next === undefined) break;
            yield next;
        }
    } finally {
        iter[Symbol.dispose]?.();
    }
}

/// Speech translation pipeline — Whisper transcribe → T5 translate.
async function speechTranslate(whisperModel, t5Model, audioBytes, { to = 'French' } = {}) {
    if (!whisperModel || typeof whisperModel.transcribe !== 'function') {
        throw new TypeError('cognition.speechTranslate: whisperModel must be a loaded transcribe model');
    }
    if (!t5Model || typeof t5Model.generate !== 'function') {
        throw new TypeError('cognition.speechTranslate: t5Model must be a loaded T5 generate model');
    }
    const transcript = await whisperModel.transcribe(audioBytes);
    const text = typeof transcript === 'string'
        ? transcript
        : (transcript?.text ?? JSON.stringify(transcript));
    const translated = await translate(t5Model, text, { to });
    return { transcript: text, translation: translated };
}

// Prompt-preset wrappers for the T5 / instruction-following lanes.
// Closes new-capabilities Items S5 + S6 — translation + summarization
// reuse the existing T5 encoder-decoder pipeline through an instruction
// prefix.  No new WIT, no new crate, no new compose: this facade helper
// wraps the user's text and delegates to the model handle returned by
// `cognition.load(ref)`.
//
// Supported T5 instruction prefixes:
//   translate English to <Lang>: <text>
//   summarize: <text>
//
// A caller that wants a non-T5 backend (SmolLM, OpenAI-remote, llama.cpp)
// gets the same prefix prepended; instruction-following LLMs read it as
// plain context, so the behavior is consistent across the backend
// picker.
async function translate(model, text, { to = 'French', from = 'English' } = {}) {
    if (!model || typeof model.generate !== 'function') {
        throw new TypeError('cognition.translate: model must be a loaded generate model');
    }
    if (typeof text !== 'string' || !text.length) {
        throw new TypeError('cognition.translate: text must be a non-empty string');
    }
    const prompt = `translate ${from} to ${to}: ${text}`;
    const r = await model.generate(prompt, { maxTokens: 256, temperature: 0.0, topP: 1.0, stopSequences: [] });
    return r.text;
}

async function summarize(model, text, { maxTokens = 128 } = {}) {
    if (!model || typeof model.generate !== 'function') {
        throw new TypeError('cognition.summarize: model must be a loaded generate model');
    }
    if (typeof text !== 'string' || !text.length) {
        throw new TypeError('cognition.summarize: text must be a non-empty string');
    }
    const prompt = `summarize: ${text}`;
    const r = await model.generate(prompt, { maxTokens, temperature: 0.0, topP: 1.0, stopSequences: [] });
    return r.text;
}

// Namespace handle for `import { cognition } from './runtime/cognition.js'`.
export const cognition = {
    ner: createNer,
    embed: createEmbedder,
    detect: createDetector,
    segment: createSegmenter,
    ocr: createOcr,
    speech: createSpeech,
    classify: createClassifier,
    classifyVit: createViTClassifier,
    transcribe: createTranscriber,
    generate: createGenerator,
    depthEstimate: createDepthEstimator,
    phonemize: createPhonemizer,
    vad: createVoiceActivityDetector,
    flow: createFlowEstimator,
    segmentSam2: createSam2Segmenter,
    trackSam2Video: createSam2VideoTracker,
    palmDetect: createPalmDetector,
    landmarksModel: createLandmarksModel,
    track: createTracker,
    // Prompt-preset wrappers around a loaded generate model.
    translate,
    summarize,
    // New capabilities (2026-10-04 plan) — crates land first,
    // composed browser-side artifacts follow in the compose pass.
    extractForeground,
    upscaleImage,
    zeroShotImageClassify,
    rerank,
    detectFaces,
    faceMesh,
    poseLandmark,
    caption,
    // Second batch (2026-10-04).
    zeroShotTextClassify,
    sentiment,
    qa,
    fillMask,
    audioClassify,
    // Third batch Tier U (2026-10-04) — composed pipelines.
    correctGrammar,
    textSearch,
    imageSearch,
    speechTranslate,
    // Third batch Tier T (2026-10-04) — new WIT capabilities.
    colorizeImage,
    zeroShotDetect,
    documentLayout,
    faceEmbed,
    // Whistle (2026-10-09) — Cactus Needle `.cact` runtime lane.
    whistleTranscribe,
    whistleEmbedSpeech,
    needleVlmDescribe,
    needleToolCall,
    needleToolCallFromAudio,
    // Needle text (2026-10-09 follow-up) — Cactus's shipped text verbs.
    needleGenerate,
    needleEmbed,
    // Vela 2.0 — semantic-routing / decision model (2026-10-09).
    vela2Choice,
    vela2Noul,
    vela2Set,
    vela2Score,
    vela2Span,
    vela2Batch,
    vela2BatchStream,
    // Phase 1: ref-based lifecycle API.
    load,
    hint,
    preload,
    pool,
    knownRefs,
    describeRef,
    metrics,
};

export default cognition;
