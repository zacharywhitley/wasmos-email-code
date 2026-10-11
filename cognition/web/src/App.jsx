// Tab shell for the Wasm-component demos this page ships. Every panel
// now drives its workload through the wasm-cm runtime-guest (adopt-
// mode); the jco lane has been retired project-wide.
//
//   - "Speech (adopt-mode)" — Inflect TTS end-to-end. See
//     ./SpeechRuntimePanel.jsx + ./adopt/speech.js.
//   - "Embed (nomic v1.5)"  — M11 nomic-embed-text-v1.5. See
//     ./EmbedRuntimePanel.jsx + ./adopt/embed.js.
//   - "Embed (e5-small-v2)" — M12 intfloat/e5-small-v2, same
//     `tegmentum:ai/embed` WIT seam as nomic, different trained
//     vocabulary + fixed 384-dim (not matryoshka). See
//     ./EmbedE5RuntimePanel.jsx + ./adopt/embed-e5.js.
//   - "OpenCV (adopt-mode)" — image ops (decode/grayscale/canny/
//     resize/encode-png) sourced from ~/git/opencv-wasm. See
//     ./OpencvPanel.jsx + ./adopt/opencv.js.
//   - "GLiNER (NER)"        — M17 knowledgator/gliner-multitask-v1.0
//     zero-shot NER. See ./GlinerRuntimePanel.jsx + ./adopt/gliner.js.
//     Ships INT8-quantized (~900 MB); upstream repo has no ONNX
//     export, so first-run requires
//     `bash crates/gliner-component/scripts/fetch_and_export_model.sh`
//     then the panel's file-upload path.
//
// # 2026-08 embed migration: jco → adopt-mode
//
// Both embed panels used to drive the composed workload through
// jco-transpiled JS (retired `EmbedPanel.jsx` / `EmbedE5Panel.jsx` +
// their partial.js siblings). jco is being retired project-wide; the
// embed panels now share the wasm-cm runtime-guest pipeline the
// speech-adopt + opencv panels already use. The user-visible surface
// (text field, task/dim controls, HuggingFace-download / file-upload
// flow, OPFS cache, cosine-vs-reference readout) is unchanged; the
// composed component is fetched at `/adopt/embed{,-e5}.runtime.wasm`
// (built by `web/scripts/build-embed{,-e5}-adopt.mjs`).
//
// All panels share the tabbed <section className="card"> chrome so the
// visual identity stays consistent. Selecting a tab unmounts the other
// panels — cheap for these components (they're all lazy about their
// wasm modules) and keeps their state independent.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';
import SpeechRuntimePanel from './SpeechRuntimePanel.jsx';
import SpeechWitRuntimePanel from './SpeechWitRuntimePanel.jsx';
import BenchmarkPanel from './BenchmarkPanel.jsx';
import EmbedRuntimePanel from './EmbedRuntimePanel.jsx';
import EmbedE5RuntimePanel from './EmbedE5RuntimePanel.jsx';
import EmbedMinilmRuntimePanel from './EmbedMinilmRuntimePanel.jsx';
import OpencvPanel from './OpencvPanel.jsx';
import GlinerRuntimePanel from './GlinerRuntimePanel.jsx';
import DetectRuntimePanel from './DetectRuntimePanel.jsx';
import OcrRuntimePanel from './OcrRuntimePanel.jsx';
import SegmentRuntimePanel from './SegmentRuntimePanel.jsx';
import VitClassifyRuntimePanel from './VitClassifyRuntimePanel.jsx';
import ClassifyLiteRtRuntimePanel from './ClassifyLiteRtRuntimePanel.jsx';
import PalmDetectRuntimePanel from './PalmDetectRuntimePanel.jsx';
import HandLandmarkRuntimePanel from './HandLandmarkRuntimePanel.jsx';
import WhisperRuntimePanel from './WhisperRuntimePanel.jsx';
import SmolLmRuntimePanel from './SmolLmRuntimePanel.jsx';
import DepthRuntimePanel from './DepthRuntimePanel.jsx';
import PhonemizePanel from './PhonemizePanel.jsx';
import VadRuntimePanel from './VadRuntimePanel.jsx';
import FlowRuntimePanel from './FlowRuntimePanel.jsx';
import Sam2RuntimePanel from './Sam2RuntimePanel.jsx';
import TrackRuntimePanel from './TrackRuntimePanel.jsx';
import PipelineGraphPanel from './PipelineGraphPanel.jsx';
import VelaFlowEditorPanel from './VelaFlowEditorPanel.jsx';
import DecisionRuntimePanel from './DecisionRuntimePanel.jsx';
import LlamaWebGpuRuntimePanel from './LlamaWebGpuRuntimePanel.jsx';
import VlmWebGpuRuntimePanel from './VlmWebGpuRuntimePanel.jsx';
import NewCapabilitiesPanel from './NewCapabilitiesPanel.jsx';
import TranslatePanel from './TranslatePanel.jsx';
import SummarizePanel from './SummarizePanel.jsx';
import MatteRuntimePanel from './MatteRuntimePanel.jsx';
import UpscaleRuntimePanel from './UpscaleRuntimePanel.jsx';
import ClipZeroShotPanel from './ClipZeroShotPanel.jsx';
import RerankRuntimePanel from './RerankRuntimePanel.jsx';
import FaceDetectRuntimePanel from './FaceDetectRuntimePanel.jsx';
import FaceMeshRuntimePanel from './FaceMeshRuntimePanel.jsx';
import PoseLandmarkRuntimePanel from './PoseLandmarkRuntimePanel.jsx';
import CaptionRuntimePanel from './CaptionRuntimePanel.jsx';
import ZeroShotTextClassifyPanel from './ZeroShotTextClassifyPanel.jsx';
import SentimentPanel from './SentimentPanel.jsx';
import QaRuntimePanel from './QaRuntimePanel.jsx';
import FillMaskPanel from './FillMaskPanel.jsx';
import AudioClassifyPanel from './AudioClassifyPanel.jsx';
import ComposedPipelinePanel from './ComposedPipelinePanel.jsx';
import GrammarPanel from './GrammarPanel.jsx';
import TextSearchPanel from './TextSearchPanel.jsx';
import ImageSearchPanel from './ImageSearchPanel.jsx';
import SpeechTranslatePanel from './SpeechTranslatePanel.jsx';
import ColorizePanel from './ColorizePanel.jsx';
import ZeroShotDetectPanel from './ZeroShotDetectPanel.jsx';
import DocumentLayoutPanel from './DocumentLayoutPanel.jsx';
import FaceEmbedPanel from './FaceEmbedPanel.jsx';
import WhistleRuntimePanel from './WhistleRuntimePanel.jsx';
import NeedleTextPanel from './NeedleTextPanel.jsx';
import NeedleVlmPanel from './NeedleVlmPanel.jsx';
import NeedleToolCallPanel from './NeedleToolCallPanel.jsx';
import Vela2Panel from './Vela2Panel.jsx';

// Tab-id → ref(s) to optimistically prewarm (CACHED level) when the
// user navigates to that panel.  Each ref kicks off the HF-fetch so
// bytes are already in OPFS by the time the user clicks "Load model".
// Panels whose refs aren't in REF_REGISTRY (user-upload lanes, mock
// shells, pure JS tabs) are omitted — nothing to prewarm.
const TAB_PREWARM_REFS = {
  'embed-minilm':  ['sentence-transformers/all-MiniLM-L6-v2'],
  'embed-e5':      ['intfloat/e5-small-v2'],
  'embed':         ['nomic-ai/nomic-embed-text-v1.5'],
  'gliner':        ['onnx-community/gliner_medium-v2.1'],
  'detect':        ['salim4n/yolov8n-detect-onnx'], // DETR + RT-DETR are too large to prewarm by default
  'classify-vit':  ['Xenova/vit-base-patch16-224'],
  'classify-litert': ['imacdonald/mobilenet_v2_1.0_224-tflite'],
  'whisper':       ['Xenova/whisper-tiny.en'],
  // Generate panel is a backend picker — prewarm all three satisfier
  // artifacts so switching the dropdown is instant.
  'smollm':        [
    'HuggingFaceTB/SmolLM2-135M-Instruct',
    'cognition://generate/via-mock',
    'cognition://generate/via-scripted',
    // T5-small is ~114 MB — intentionally omitted from hint() auto-prewarm;
    // user clicks "Load" to opt in.
  ],
  'segment':       ['Xenova/segformer-b0-finetuned-ade-512-512'],
  'depth':         ['Xenova/depth-anything-small-hf'],
  'ocr':           ['cognition://ocr/craft+trocr-small-printed'],
};

const TABS = [
  { id: 'speech-adopt', label: 'Speech (adopt-mode)' },
  { id: 'speech-wit', label: 'Speech (WIT, scaffold)' },
  { id: 'embed', label: 'Embed (nomic v1.5)' },
  { id: 'embed-e5', label: 'Embed (e5-small-v2)' },
  { id: 'embed-minilm', label: 'Embed (all-MiniLM-L6-v2)' },
  { id: 'opencv', label: 'OpenCV (adopt-mode)' },
  { id: 'gliner', label: 'GLiNER (NER)' },
  { id: 'detect', label: 'Detect (YOLOv8n)' },
  { id: 'classify-vit', label: 'Classify (ViT ImageNet)' },
  { id: 'classify-litert', label: 'Classify (LiteRT · MobileNet V2)' },
  { id: 'palm-detect', label: 'Palm detect (LiteRT · MediaPipe)' },
  { id: 'hand-landmark', label: 'Hand landmark (LiteRT · MediaPipe full)' },
  { id: 'whisper', label: 'Transcribe (Whisper tiny.en)' },
  { id: 'smollm', label: 'Generate (SmolLM · WIT shape)' },
  { id: 'phonemize', label: 'Phonemize (static table)' },
  { id: 'vad', label: 'VAD (webrtc-vad · mic)' },
  { id: 'ocr', label: 'OCR (scaffold)' },
  { id: 'segment', label: 'Segment (scaffold)' },
  { id: 'depth', label: 'Depth (Depth-Anything v2)' },
  { id: 'flow', label: 'Optical flow (RAFT)' },
  { id: 'sam2', label: 'Segment (SAM-2 prompt)' },
  { id: 'track', label: 'Track (ByteTrack)' },
  { id: 'decision', label: 'Decision (typed inference)' },
  { id: 'llama-webgpu', label: 'Llama-on-WebGPU (adopt-mode)' },
  { id: 'vlm-webgpu', label: 'VLM (image → text)' },
  { id: 'pipeline-graph', label: 'Pipeline graph (xyFlow)' },
  { id: 'velaflow', label: 'VelaFlow editor' },
  { id: 'benchmark', label: 'Benchmark (time-to-first-infer)' },
  // new-capabilities 2026-10-04 plan
  { id: 'translate',       label: 'Translate (T5 preset)' },
  { id: 'summarize',       label: 'Summarize (T5 preset)' },
  { id: 'matte',           label: 'Background removal (RMBG-1.4)' },
  { id: 'upscale',         label: 'Super-resolution (SwinIR x2)' },
  { id: 'clip-zero-shot',  label: 'CLIP zero-shot classify' },
  { id: 'rerank',          label: 'Rerank (bge-reranker)' },
  { id: 'face-detect',     label: 'Face detect (RetinaFace)' },
  { id: 'face-mesh',       label: 'FaceMesh (MediaPipe)' },
  { id: 'pose-landmark',   label: 'Pose (MoveNet)' },
  { id: 'caption',         label: 'Caption (ViT-GPT2)' },
  // second-batch 2026-10-04 plan
  { id: 'zero-shot-text', label: 'Zero-shot text classify (BART-MNLI)' },
  { id: 'sentiment',      label: 'Sentiment (DistilBERT SST-2)' },
  { id: 'qa',             label: 'Question answering (DistilBERT-SQuAD)' },
  { id: 'fill-mask',      label: 'Fill-mask (BERT-base)' },
  { id: 'audio-classify', label: 'Audio classify (YAMNet)' },
  { id: 'composed-pipeline', label: 'Composed pipeline (chaining)' },
  // third-batch 2026-10-04 plan — Tier U (no new infra)
  { id: 'grammar',        label: 'Grammar correction (T5 preset)' },
  { id: 'text-search',    label: 'Text corpus search' },
  { id: 'image-search',   label: 'Image corpus search (CLIP)' },
  { id: 'speech-translate', label: 'Speech translation (Whisper → T5)' },
  // third-batch Tier T (new WIT crates)
  { id: 'colorize',       label: 'Colorize (DDColor)' },
  { id: 'zero-shot-detect', label: 'Zero-shot detect (OWLv2)' },
  { id: 'document-layout', label: 'Document layout (LayoutLMv3)' },
  { id: 'face-embed',     label: 'Face identity (FaceNet + similarity)' },
  // Whistle (2026-10-09) — Cactus Compute Needle `.cact` lane
  { id: 'whistle',        label: 'Whistle ASR (Cactus · 16.9 MB)' },
  { id: 'needle-text',    label: 'Needle 3 (Cactus · text completion)' },
  { id: 'needle-vlm',     label: 'Needle VLM (Cactus · image → text)' },
  { id: 'needle-tool-call', label: 'Needle tool-call (Cactus · structured)' },
  { id: 'vela2',            label: 'Vela 2.0 (semantic router · ModernBERT · 0.3B)' },
  { id: 'new-capabilities', label: 'New capabilities (preview summary)' },
];

export default function App() {
  const [tab, setTab] = useState('speech-adopt');

  return (
    <main className="app">
      <section className="card">
        <h1>cognition browser demo</h1>
        {/*
          Panel picker.  The tab row grew past the viewport width
          once seven panels were live — swap the horizontal button
          strip for a labelled <select>.  Same underlying state,
          just a compacter chooser.  The aria-labelled group + the
          select's implicit list semantics keep the picker
          keyboard-navigable.
        */}
        <div className="tabbar" role="group" aria-label="Component picker">
          <label className="tab-picker">
            Component:
            <select
              value={tab}
              onChange={(e) => {
                const next = e.target.value;
                setTab(next);
                for (const ref of TAB_PREWARM_REFS[next] ?? []) {
                  cognition.hint(ref);
                }
              }}
              aria-label="Component picker"
            >
              {TABS.map((t) => (
                <option key={t.id} value={t.id}>{t.label}</option>
              ))}
            </select>
          </label>
        </div>

        <div className="tab-panel">
          {tab === 'speech-adopt' && <SpeechRuntimePanel />}
          {tab === 'speech-wit' && <SpeechWitRuntimePanel />}
          {tab === 'embed' && <EmbedRuntimePanel />}
          {tab === 'embed-e5' && <EmbedE5RuntimePanel />}
          {tab === 'embed-minilm' && <EmbedMinilmRuntimePanel />}
          {tab === 'opencv' && <OpencvPanel />}
          {tab === 'gliner' && <GlinerRuntimePanel />}
          {tab === 'detect' && <DetectRuntimePanel />}
          {tab === 'classify-vit' && <VitClassifyRuntimePanel />}
          {tab === 'classify-litert' && <ClassifyLiteRtRuntimePanel />}
          {tab === 'palm-detect' && <PalmDetectRuntimePanel />}
          {tab === 'hand-landmark' && <HandLandmarkRuntimePanel />}
          {tab === 'whisper' && <WhisperRuntimePanel />}
          {tab === 'smollm' && <SmolLmRuntimePanel />}
          {tab === 'phonemize' && <PhonemizePanel />}
          {tab === 'vad' && <VadRuntimePanel />}
          {tab === 'ocr' && <OcrRuntimePanel />}
          {tab === 'segment' && <SegmentRuntimePanel />}
          {tab === 'depth' && <DepthRuntimePanel />}
          {tab === 'flow' && <FlowRuntimePanel />}
          {tab === 'sam2' && <Sam2RuntimePanel />}
          {tab === 'track' && <TrackRuntimePanel />}
          {tab === 'decision' && <DecisionRuntimePanel />}
          {tab === 'llama-webgpu' && <LlamaWebGpuRuntimePanel />}
          {tab === 'vlm-webgpu' && <VlmWebGpuRuntimePanel />}
          {tab === 'pipeline-graph' && <PipelineGraphPanel />}
          {tab === 'velaflow' && <VelaFlowEditorPanel />}
          {tab === 'benchmark' && <BenchmarkPanel />}
          {tab === 'translate' && <TranslatePanel />}
          {tab === 'summarize' && <SummarizePanel />}
          {tab === 'matte' && <MatteRuntimePanel />}
          {tab === 'upscale' && <UpscaleRuntimePanel />}
          {tab === 'clip-zero-shot' && <ClipZeroShotPanel />}
          {tab === 'rerank' && <RerankRuntimePanel />}
          {tab === 'face-detect' && <FaceDetectRuntimePanel />}
          {tab === 'face-mesh' && <FaceMeshRuntimePanel />}
          {tab === 'pose-landmark' && <PoseLandmarkRuntimePanel />}
          {tab === 'caption' && <CaptionRuntimePanel />}
          {tab === 'zero-shot-text' && <ZeroShotTextClassifyPanel />}
          {tab === 'sentiment' && <SentimentPanel />}
          {tab === 'qa' && <QaRuntimePanel />}
          {tab === 'fill-mask' && <FillMaskPanel />}
          {tab === 'audio-classify' && <AudioClassifyPanel />}
          {tab === 'composed-pipeline' && <ComposedPipelinePanel />}
          {tab === 'grammar' && <GrammarPanel />}
          {tab === 'text-search' && <TextSearchPanel />}
          {tab === 'image-search' && <ImageSearchPanel />}
          {tab === 'speech-translate' && <SpeechTranslatePanel />}
          {tab === 'colorize' && <ColorizePanel />}
          {tab === 'zero-shot-detect' && <ZeroShotDetectPanel />}
          {tab === 'document-layout' && <DocumentLayoutPanel />}
          {tab === 'face-embed' && <FaceEmbedPanel />}
          {tab === 'whistle' && <WhistleRuntimePanel />}
          {tab === 'needle-text' && <NeedleTextPanel />}
          {tab === 'needle-vlm' && <NeedleVlmPanel />}
          {tab === 'needle-tool-call' && <NeedleToolCallPanel />}
          {tab === 'vela2' && <Vela2Panel />}
          {tab === 'new-capabilities' && <NewCapabilitiesPanel />}
        </div>

        <div className="footer">
          Speech (adopt-mode Inflect TTS), Milestones 11 (nomic embed) /
          12 (e5 embed), OpenCV, and M17 GLiNER (zero-shot NER) shells.
          See <code>web/README.md</code> for dev workflow.
        </div>
      </section>
    </main>
  );
}
