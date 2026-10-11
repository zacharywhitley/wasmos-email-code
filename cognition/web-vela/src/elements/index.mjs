// @cognition/elements — browser-native custom elements exposing
// each Cognition ML capability as a DOM primitive.
//
// # Design
//
// Each `<cognition-*>` element:
//   - Owns its wasm pipeline (composed wasm + xet cache + shim).
//   - Renders its own shadow-DOM controls + result area.
//   - Fires `cognition-ready`, `cognition-run-start`,
//     `cognition-result`, `cognition-error` CustomEvents so any
//     framework or plain HTML can observe.
//   - Exposes `el.ready → Promise` and `el.run(...)` for
//     programmatic use.
//
// # Usage
//
// Plain HTML — just import once and drop the tag:
//
//     <script type="module" src="/src/elements/index.mjs"></script>
//     <cognition-decision></cognition-decision>
//
// Vela — a wasm-component-driven guest emits a snapshot that
// includes `<cognition-decision>`; the DomPatcher writes the
// tag and the browser fires `connectedCallback` which boots
// the pipeline.  No framework mediation.
//
// React / Vue / Svelte — the element is DOM.  Drop directly
// or wrap in a thin binding.
//
// # Registered elements
//
// Live (wired to a working runtime):
//   <cognition-decision>       — llama.cpp WebGPU + candidate-logits
//   <cognition-llama-webgpu>   — streaming text generation
//   <cognition-vlm>            — image + prompt → text
//   <cognition-speech>         — text → WAV (Inflect TTS)
//   <cognition-embed>          — nomic-embed sentence vectors
//   <cognition-embed-e5>       — e5-small-v2 sentence vectors
//   <cognition-gliner>         — zero-shot NER
//   <cognition-opencv>         — image ops
//   <cognition-pipeline-graph> — wac composition viewer
//   <cognition-flow-editor>    — editable node canvas
//
// Substrate available but browser runtime wrapper not yet
// authored (composed wasms exist in cognition/dist/):
//   <cognition-detect>         — object detection
//   <cognition-segment>        — object segmentation
//   <cognition-ocr>            — OCR pipeline
//   <cognition-classify>       — image classification
//
// Each unwired element shows a clear "runtime wrapper needed"
// message and links to the wiring recipe in
// docs/vela-migration.md.

import { CognitionDecisionElement } from "./cognition-decision.mjs";
import { CognitionLlamaWebgpuElement } from "./cognition-llama-webgpu.mjs";
import { CognitionVlmElement } from "./cognition-vlm.mjs";
import { CognitionSpeechElement } from "./cognition-speech.mjs";
import { CognitionEmbedElement } from "./cognition-embed.mjs";
import { CognitionEmbedE5Element } from "./cognition-embed-e5.mjs";
import { CognitionGlinerElement } from "./cognition-gliner.mjs";
import { CognitionOpencvElement } from "./cognition-opencv.mjs";
import { CognitionPipelineGraphElement } from "./cognition-pipeline-graph.mjs";
import { CognitionFlowEditorElement } from "./cognition-flow-editor.mjs";

// Substrate-only elements — clear pending-wiring stubs.
import { CognitionDetectElement } from "./cognition-detect.mjs";
import { CognitionSegmentElement } from "./cognition-segment.mjs";
import { CognitionOcrElement } from "./cognition-ocr.mjs";
import { CognitionClassifyElement } from "./cognition-classify.mjs";
import { CognitionGlinerWitElement } from "./cognition-gliner-wit.mjs";
import { CognitionEmbedMinilmWitElement } from "./cognition-embed-minilm-wit.mjs";
import { CognitionEmbedE5WitElement } from "./cognition-embed-e5-wit.mjs";
import { CognitionEmbedNomicWitElement } from "./cognition-embed-nomic-wit.mjs";
import { CognitionClassifyWitElement } from "./cognition-classify-wit.mjs";
import { CognitionSpeechWitElement } from "./cognition-speech-wit.mjs";

export {
    CognitionDecisionElement,
    CognitionLlamaWebgpuElement,
    CognitionVlmElement,
    CognitionSpeechElement,
    CognitionEmbedElement,
    CognitionEmbedE5Element,
    CognitionGlinerElement,
    CognitionOpencvElement,
    CognitionPipelineGraphElement,
    CognitionFlowEditorElement,
    CognitionDetectElement,
    CognitionSegmentElement,
    CognitionOcrElement,
    CognitionClassifyElement,
    CognitionGlinerWitElement,
    CognitionEmbedMinilmWitElement,
    CognitionEmbedE5WitElement,
    CognitionEmbedNomicWitElement,
    CognitionClassifyWitElement,
    CognitionSpeechWitElement,
};
