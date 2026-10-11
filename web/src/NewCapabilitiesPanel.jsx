// New-capabilities preview panel — one place to see every item
// scaffolded under docs/new-capabilities-plan-2026-10-04.md.
//
// Each row:
//   * clicking the ref calls `cognition.load({ref})` so the lifecycle
//     plumbing is exercised end-to-end (REF → acquire → cache →
//     materialise), surfacing a clear `composed-artifact-pending`
//     error until the wasmos-compose + wit-bindgen pass lands the
//     actual composed .wasm.
//   * progress phase + bytes are reported in the status cell.
//
// Replaces separate MatteRuntimePanel / RerankRuntimePanel / etc.
// (listed in the plan) with a single compact scaffold.  Dedicated
// per-item panels can split out of this one as each composition
// finishes.

import React, { useState } from 'react';
import { cognition } from './runtime/cognition.js';

const ITEMS = [
    {
        tier: 'S1',
        label: 'Background removal',
        ref: 'briaai/RMBG-1.4',
        detail: 'BRIA RMBG-1.4 — 1024×1024 sigmoid foreground mask, composited into RGBA.',
        wit: 'tegmentum:ai/matte',
        method: 'extractForeground',
    },
    {
        tier: 'S2',
        label: 'Super-resolution',
        ref: 'Xenova/swin2sr-classical-sr-x2-64',
        detail: 'SwinIR / Swin2SR 2× tiled upscale with Hann-window feathering.',
        wit: 'tegmentum:ai/upscale',
        method: 'upscale',
    },
    {
        tier: 'S3',
        label: 'CLIP zero-shot classify',
        ref: 'Xenova/clip-vit-base-patch32',
        detail: 'CLIP ViT-B/32 — image + candidate labels → softmax over similarities.',
        wit: 'tegmentum:ai/zero-shot-image-classify',
        method: 'classify',
    },
    {
        tier: 'S4',
        label: 'Reranker',
        ref: 'BAAI/bge-reranker-base',
        detail: 'bge-reranker-base cross-encoder (query + N docs → sorted scores).',
        wit: 'tegmentum:ai/rerank',
        method: 'rerank',
    },
    {
        tier: 'S4',
        label: 'Reranker (compact)',
        ref: 'Xenova/ms-marco-MiniLM-L-6-v2',
        detail: 'ms-marco MiniLM-L-6-v2 — same shape, ~90 MB.',
        wit: 'tegmentum:ai/rerank',
        method: 'rerank',
    },
    {
        tier: 'M3',
        label: 'Face detect',
        ref: 'Xenova/retinaface-resnet50',
        detail: 'RetinaFace with 5-landmark regression and in-component NMS.',
        wit: 'tegmentum:ai/face-detect',
        method: 'detect',
    },
    {
        tier: 'M1',
        label: 'MediaPipe FaceMesh',
        ref: 'cognition://face-landmark/mediapipe',
        detail: 'BlazeFace detector → facemesh landmarker; 468 keypoints + irises.',
        wit: 'tegmentum:ai/face-landmark',
        method: 'detectFaces',
    },
    {
        tier: 'M2',
        label: 'MoveNet pose',
        ref: 'cognition://pose-landmark/movenet',
        detail: 'MoveNet single-pose lightning — 17 COCO keypoints single-shot.',
        wit: 'tegmentum:ai/pose-landmark',
        method: 'detectPoses',
    },
    {
        tier: 'M4',
        label: 'Image captioning',
        ref: 'nlpconnect/vit-gpt2-image-captioning',
        detail: 'ViT encoder + GPT-2 autoregressive decoder (TrOCR shape).',
        wit: 'tegmentum:ai/caption',
        method: 'describe',
    },
    {
        tier: 'N1',
        label: 'Zero-shot text classify',
        ref: 'Xenova/bart-large-mnli',
        detail: 'NLI-based classifier — N forward passes, entailment logit per candidate label.',
        wit: 'tegmentum:ai/zero-shot-text-classify',
        method: 'classify',
    },
    {
        tier: 'N2',
        label: 'Sentiment',
        ref: 'Xenova/distilbert-base-uncased-finetuned-sst-2-english',
        detail: 'DistilBERT SST-2 single-pass POS/NEG classifier.',
        wit: 'tegmentum:ai/sentiment',
        method: 'analyze',
    },
    {
        tier: 'N3',
        label: 'Extractive QA',
        ref: 'Xenova/distilbert-base-cased-distilled-squad',
        detail: 'DistilBERT-SQuAD pair encoder; (start, end) argmax span decode.',
        wit: 'tegmentum:ai/qa',
        method: 'ask',
    },
    {
        tier: 'N4',
        label: 'Fill-mask',
        ref: 'Xenova/bert-base-uncased',
        detail: 'BERT MLM top-K completions at the [MASK] position.',
        wit: 'tegmentum:ai/fill-mask',
        method: 'fill',
    },
    {
        tier: 'N5',
        label: 'Audio classification (YAMNet)',
        ref: 'cognition://audio-classify/yamnet',
        detail: 'YAMNet TFLite — 521 AudioSet classes via LiteRT lane.',
        wit: 'tegmentum:ai/audio-classify',
        method: 'classify',
    },
    {
        tier: 'T1',
        label: 'Image colorization',
        ref: 'onnx-community/ddcolor-paper-tiny',
        detail: 'DDColor — L → AB chroma regression, Lab→RGB recompose.',
        wit: 'tegmentum:ai/colorize',
        method: 'colorize',
    },
    {
        tier: 'T2',
        label: 'Zero-shot object detection (OWLv2)',
        ref: 'Xenova/owlv2-base-patch16-ensemble',
        detail: '"Find any object named by text prompts" via text-conditioned region proposer.',
        wit: 'tegmentum:ai/zero-shot-detect',
        method: 'detect',
    },
    {
        tier: 'T3',
        label: 'Document layout (LayoutLMv3)',
        ref: 'Xenova/layoutlmv3-base',
        detail: 'Classifies page regions into title / paragraph / table / figure / etc.',
        wit: 'tegmentum:ai/document-layout',
        method: 'analyze',
    },
    {
        tier: 'T4',
        label: 'Face identity (FaceNet)',
        ref: 'Xenova/facenet-pytorch-vggface2',
        detail: 'L2-normalized identity embedding per face; composes with M3 face-detect.',
        wit: 'tegmentum:ai/face-embed',
        method: 'embed',
    },
    {
        tier: 'W',
        label: 'Whistle (Cactus ASR)',
        ref: 'Cactus-Compute/whistle',
        detail: '16.9 MB `.cact` bundle · Needle engine · word timestamps + lang detect + speech embed. Audio path blocked on upstream WIT extension.',
        wit: 'tegmentum:ai/whistle',
        method: 'transcribe',
    },
    {
        tier: 'W',
        label: 'Needle 3 text (Cactus)',
        ref: 'Cactus-Compute/needle3',
        detail: '35 MB `.cact` · text completion + embed via Cactus\'s shipped cactus:needle/engine@3.0.0 WIT.',
        wit: 'tegmentum:ai/text-generation',
        method: 'generate',
    },
];

export default function NewCapabilitiesPanel() {
    const [rows, setRows] = useState(ITEMS.map((it) => ({ ...it, status: 'idle', detail2: null })));

    async function probe(idx) {
        setRows((prev) => prev.map((r, i) => i === idx ? { ...r, status: 'loading…', detail2: null } : r));
        try {
            const model = await cognition.load({
                ref: ITEMS[idx].ref,
                onProgress: (p) => {
                    setRows((prev) => prev.map((r, i) => i === idx
                        ? { ...r, status: `${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}` }
                        : r
                    ));
                },
            });
            const d2 = model.composedOk
                ? `composed artifact present at ${model.composedUrl}; bindings-guest wiring pending`
                : `composed artifact pending at ${model.composedUrl ?? '<unset>'}`;
            setRows((prev) => prev.map((r, i) => i === idx
                ? { ...r, status: 'cached', detail2: d2 }
                : r
            ));
        } catch (e) {
            setRows((prev) => prev.map((r, i) => i === idx
                ? { ...r, status: 'error', detail2: String(e?.message ?? e) }
                : r
            ));
        }
    }

    return (
        <div className="panel">
            <h2>New capabilities (preview)</h2>
            <p className="label">
                Items scaffolded under <code>docs/new-capabilities-plan-2026-10-04.md</code>.
                Each row's semantic Rust crate compiles clean on <code>wasm32-wasip1</code>; the
                browser-side composed artifact is pending the <code>wasmos-compose</code> + <code>wit-js-bindgen</code> pass.
                Click <strong>Probe</strong> to run <code>cognition.load({'{ ref }'})</code> end-to-end —
                acquire + cache succeeds for refs with public HF artifacts; invoking the capability
                raises a <code>composed-artifact-pending</code> error pointing at the plan.
            </p>
            <table style={{ width: '100%', borderCollapse: 'collapse', fontSize: '0.9em' }}>
                <thead>
                    <tr style={{ borderBottom: '1px solid #ccc', textAlign: 'left' }}>
                        <th style={{ padding: '0.3rem 0.5rem' }}>Tier</th>
                        <th style={{ padding: '0.3rem 0.5rem' }}>Capability</th>
                        <th style={{ padding: '0.3rem 0.5rem' }}>Ref</th>
                        <th style={{ padding: '0.3rem 0.5rem' }}>WIT</th>
                        <th style={{ padding: '0.3rem 0.5rem' }}>Status</th>
                        <th style={{ padding: '0.3rem 0.5rem' }}></th>
                    </tr>
                </thead>
                <tbody>
                    {rows.map((r, i) => (
                        <tr key={i} style={{ borderBottom: '1px solid #eee', verticalAlign: 'top' }}>
                            <td style={{ padding: '0.3rem 0.5rem', fontFamily: 'monospace' }}>{r.tier}</td>
                            <td style={{ padding: '0.3rem 0.5rem' }}>
                                <strong>{r.label}</strong><br />
                                <span style={{ color: '#666', fontSize: '0.85em' }}>{r.detail}</span>
                                {r.detail2 && <><br /><span style={{ color: '#994400', fontSize: '0.8em' }}>{r.detail2}</span></>}
                            </td>
                            <td style={{ padding: '0.3rem 0.5rem', fontFamily: 'monospace', fontSize: '0.8em' }}>{r.ref}</td>
                            <td style={{ padding: '0.3rem 0.5rem', fontFamily: 'monospace', fontSize: '0.8em' }}>{r.wit}<br/>#{r.method}</td>
                            <td style={{ padding: '0.3rem 0.5rem', fontFamily: 'monospace', fontSize: '0.8em' }}>{r.status}</td>
                            <td style={{ padding: '0.3rem 0.5rem' }}>
                                <button onClick={() => probe(i)}>Probe</button>
                            </td>
                        </tr>
                    ))}
                </tbody>
            </table>
            <p className="label" style={{ marginTop: '1rem' }}>
                L-tier items (text-to-image, pyannote diarization, audio denoise) are documented in the plan
                as spike-first — no scaffolded crates in this pass.
            </p>
        </div>
    );
}
