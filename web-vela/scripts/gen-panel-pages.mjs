// One-shot generator for every panel HTML page.  Each page:
//   * mounts the widget as a custom element (this is the panel),
//   * lists the underlying JS API call so a developer can see
//     the "one line" they'd write against the raw cognition
//     module (not the widget wrapper).

import { writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(HERE, "..");

const PANELS = [
    {
        slug: "decision", title: "Decision", tagName: "cognition-decision",
        lede: "Real llama.cpp on WebGPU scores each candidate; JS softmaxes into a distribution.",
        apiExample:
`import { getLlamaWebgpuService } from "@cognition/adopt/llama-webgpu.js";
import { createShimDecisionClient } from "@cognition/decision/shim-client.js";

const service = await getLlamaWebgpuService({ modelId, ggufBytes });
const client  = createShimDecisionClient(service);

const r = await client.choose(state, question);
// r.winner       → "billing"
// r.distribution → [{ id, probability }, …]
// r.confidence   → 1 − entropy / max_entropy`,
    },
    {
        slug: "vlm", title: "VLM", tagName: "cognition-vlm",
        lede: "Image + prompt → streaming text via libllama + libmtmd on WebGPU.",
        apiExample:
`import { getVlmWebgpuService } from "@cognition/adopt/vlm-webgpu.js";

const service = await getVlmWebgpuService({
  modelId, textGgufBytes, mmprojGgufBytes,
});

for await (const piece of service.generateStream({
  prompt, imageRgb, imageWidth, imageHeight, maxTokens,
})) {
  output += piece;
}`,
    },
    {
        slug: "llama-webgpu", title: "Llama-webgpu", tagName: "cognition-llama-webgpu",
        lede: "Prompt → streamed token output via libllama on WebGPU.",
        apiExample:
`import { getLlamaWebgpuService } from "@cognition/adopt/llama-webgpu.js";

const service = await getLlamaWebgpuService({ modelId, ggufBytes });

for await (const piece of service.generateStream(prompt, { maxTokens })) {
  output += piece;
}`,
    },
    {
        slug: "speech", title: "Speech", tagName: "cognition-speech",
        lede: "Text → f32 samples → WAV playback via Inflect TTS.",
        apiExample:
`import { synthesize } from "@cognition/runtime/speech.js";

const audio = await synthesize(text, { speed, seed });
// audio.samples     → Float32Array (interleaved)
// audio.sampleRate  → 22050
// audio.channels    → 1`,
    },
    {
        slug: "embed", title: "Embed", tagName: "cognition-embed",
        lede: "Text → f32 vector via nomic-embed-text-v1.5 under ONNX Runtime WebGPU.",
        apiExample:
`import { getEmbedService, provideModelBytes } from "@cognition/runtime/embed.js";

await provideModelBytes("nomic-embed-text-v1.5", { onnxBytes, tokenizerBytes });
const { embed } = await getEmbedService();

const { vector } = await embed(text, "document", 256);
// vector → Float32Array(256)  — matryoshka-truncated`,
    },
    {
        slug: "embed-e5", title: "Embed E5", tagName: "cognition-embed-e5",
        lede: "Text → f32 vector via intfloat/e5-small-v2 under ONNX Runtime WebGPU.",
        apiExample:
`import { getEmbedE5Service, provideModelBytes } from "@cognition/runtime/embed-e5.js";

await provideModelBytes("e5-small-v2", { onnxBytes, tokenizerBytes });
const { embed } = await getEmbedE5Service();

const { vector } = await embed(text, "query");
// vector → Float32Array(384)`,
    },
    {
        slug: "gliner", title: "GLiNER", tagName: "cognition-gliner",
        lede: "Text + candidate labels → detected entity spans via zero-shot NER.",
        apiExample:
`import { getGlinerService, provideModelBytes } from "@cognition/runtime/gliner.js";

await provideModelBytes("gliner_medium-v2.1", { onnxBytes, tokenizerBytes });
const svc = await getGlinerService();

const spans = await svc.predictEntities(text, labels, threshold);
// spans → [{ label, text, score, start, end }, …]`,
    },
    {
        slug: "opencv", title: "OpenCV", tagName: "cognition-opencv",
        lede: "Image in → op → image out (grayscale / canny / resize).",
        apiExample:
`import { decode, toGrayscale, canny, resize, encodePng }
  from "@cognition/runtime/opencv.js";

const img = await decode(inputBytes, "rgba8");
const out = await toGrayscale(img);
const pngBytes = await encodePng(out);`,
    },
    {
        slug: "pipeline-graph", title: "Pipeline graph", tagName: "cognition-pipeline-graph",
        lede: "Read-only viewer for a wac→xyflow composition emit.",
        apiExample:
`import { defineVelaFlow } from "@xyflow/vela";

defineVelaFlow();
const flow = document.createElement("vela-flow");
flow.nodes = laidOutNodes;
flow.edges = edges;
flow.fitViewOnInit = true;
document.body.appendChild(flow);`,
    },
    {
        slug: "flow-editor", title: "Vela flow editor", tagName: "cognition-flow-editor",
        lede: "Editable node canvas with add / clear / fit-view + localStorage persistence.",
        apiExample:
`import { defineVelaFlow } from "@xyflow/vela";

defineVelaFlow();
const flow = document.createElement("vela-flow");
flow.nodes = [{ id: "1", position: { x: 0, y: 0 }, data: { label: "input" } }];
flow.edges = [];
flow.addEventListener("connect", (e) =&gt; { /* persist */ });`,
    },
    {
        slug: "detect", title: "Object detection", tagName: "cognition-detect",
        lede: "YOLO / RT-DETR family object detection (substrate present; runtime wrapper pending).",
        apiExample:
`// Once web/src/runtime/detect.js is authored:
import { getDetectService, provideModelBytes } from "@cognition/runtime/detect.js";

await provideModelBytes(modelName, { onnxBytes });
const svc = await getDetectService();

const boxes = await svc.detect(imageRgb, imageWidth, imageHeight);
// boxes → [{ label, score, x, y, w, h }, …]`,
    },
    {
        slug: "segment", title: "Segmentation", tagName: "cognition-segment",
        lede: "SAM-2 and semantic segmentation (substrate present; runtime wrapper pending).",
        apiExample:
`// Once web/src/runtime/segment.js is authored:
import { getSegmentService, provideModelBytes } from "@cognition/runtime/segment.js";

await provideModelBytes(modelName, { onnxBytes });
const svc = await getSegmentService();

const masks = await svc.segment(imageRgb, imageWidth, imageHeight, promptPoints);
// masks → [{ mask: Uint8Array, score, label? }, …]`,
    },
    {
        slug: "ocr", title: "OCR pipeline", tagName: "cognition-ocr",
        lede: "CRAFT + TrOCR OCR pipeline (substrate present; runtime wrapper pending).",
        apiExample:
`// Once web/src/runtime/ocr.js is authored:
import { getOcrService, provideModelBytes } from "@cognition/runtime/ocr.js";

await provideModelBytes({ craftBytes, trocrEncoderBytes, trocrDecoderBytes });
const svc = await getOcrService();

const lines = await svc.recognize(imageRgb, imageWidth, imageHeight);
// lines → [{ text, score, box: { x, y, w, h } }, …]`,
    },
    {
        slug: "classify", title: "Image classification", tagName: "cognition-classify",
        lede: "ViT / MobileNet image classification (substrate present; runtime wrapper pending).",
        apiExample:
`// Once web/src/runtime/classify.js is authored:
import { getClassifyService, provideModelBytes } from "@cognition/runtime/classify.js";

await provideModelBytes(modelName, { onnxBytes, labels });
const svc = await getClassifyService();

const preds = await svc.classify(imageRgb, imageWidth, imageHeight);
// preds → [{ label, score }, …]  (top-k sorted)`,
    },
];

function escapeHtml(s) {
    return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function page({ slug, title, tagName, lede, apiExample }) {
    return `<!doctype html>
<html lang="en">
<head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>Cognition — ${title}</title>
    <link rel="stylesheet" href="/src/panel.css" />
</head>
<body>
    <nav><a href="/">← All panels</a></nav>
    <h1>${title}</h1>
    <p class="lede">${lede}</p>

    <${tagName}${slug === "pipeline-graph" ? ' src="/wasi-stack.xyflow.json"' : ""}></${tagName}>

    <details class="snippet">
        <summary>The underlying JS API</summary>
        <pre><code>${escapeHtml(apiExample)}</code></pre>
    </details>

    <script type="module" src="/src/elements/index.mjs"></script>
</body>
</html>
`;
}

for (const p of PANELS) {
    const out = resolve(ROOT, `${p.slug}.html`);
    writeFileSync(out, page(p));
    // eslint-disable-next-line no-console
    console.error(`wrote ${out}`);
}
