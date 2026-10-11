// <cognition-detect> — object detection (YOLOv8n) through the
// WIT-components path.  Phase 3.2 Session 3 follow-up — full
// end-to-end inference, not just instantiate.

import { getDetectService } from "@cognition/runtime/detect.js";
import { emit, fetchModel, initShell, paintYield } from "./_shared.mjs";

const MODEL = {
    name: "yolov8n",
    hfRepo: "salim4n/yolov8n-detect-onnx",
    artifacts: [
        { runtime: "onnx", path: "yolov8n-onnx-web/yolov8n.onnx" },
    ],
    namespace: "cognition-yolov8n",
};

// COCO-80 labels, inline (matches crates/detect-component/tests/fixtures/
// labels_coco80.json — 783 B so inlining avoids an extra fetch).
const LABELS_COCO80 = [
    "person","bicycle","car","motorcycle","airplane","bus","train","truck","boat",
    "traffic light","fire hydrant","stop sign","parking meter","bench","bird","cat",
    "dog","horse","sheep","cow","elephant","bear","zebra","giraffe","backpack",
    "umbrella","handbag","tie","suitcase","frisbee","skis","snowboard","sports ball",
    "kite","baseball bat","baseball glove","skateboard","surfboard","tennis racket",
    "bottle","wine glass","cup","fork","knife","spoon","bowl","banana","apple",
    "sandwich","orange","broccoli","carrot","hot dog","pizza","donut","cake","chair",
    "couch","potted plant","bed","dining table","toilet","tv","laptop","mouse",
    "remote","keyboard","cell phone","microwave","oven","toaster","sink",
    "refrigerator","book","clock","vase","scissors","teddy bear","hair drier",
    "toothbrush",
];

function inferImageFormat(file) {
    const name = (file.name || "").toLowerCase();
    if (name.endsWith(".jpg") || name.endsWith(".jpeg")) return "jpeg";
    if (name.endsWith(".png")) return "png";
    if (name.endsWith(".webp")) return "webp";
    // fallback to MIME
    const t = (file.type || "").toLowerCase();
    if (t.includes("png")) return "png";
    if (t.includes("webp")) return "webp";
    return "jpeg";
}

export class CognitionDetectElement extends HTMLElement {
    constructor() {
        super();
        this._ready = null;
        this._buildDom();
    }
    connectedCallback() { if (!this._ready) this._ready = this._boot(); }
    get ready() { return this._ready ?? Promise.reject(new Error("not connected")); }
    async run() { await this.ready; return this._runOnce(); }

    _buildDom() {
        const { root, statusEl, progress, setStatus, progressWrap } = initShell(this, { booting: true });
        this._setStatus = setStatus;
        this._progress = progress;

        const info = document.createElement("div");
        info.className = "label";
        info.innerHTML = `
            <strong>WIT-composed detect (YOLOv8n).</strong>
            Native-shape <code>detect.composed.wasm</code> through
            <code>wasi-browser-*</code> components, with OPFS
            in-memory backend staging <code>model.onnx</code> +
            <code>labels.json</code> under
            <code>/models/yolov8n/</code>.
        `;
        root.appendChild(info);

        const iRow = document.createElement("div"); iRow.className = "row";
        const iLbl = document.createElement("div"); iLbl.className = "label"; iLbl.textContent = "Image";
        iRow.appendChild(iLbl);
        this._imgEl = document.createElement("input");
        this._imgEl.type = "file"; this._imgEl.accept = "image/jpeg,image/png,image/webp";
        iRow.appendChild(this._imgEl);
        root.appendChild(iRow);

        const oRow = document.createElement("div"); oRow.className = "row inline";
        const cL = document.createElement("label"); cL.textContent = "Confidence ";
        this._confEl = document.createElement("input");
        this._confEl.type = "number"; this._confEl.min = "0"; this._confEl.max = "1";
        this._confEl.step = "0.05"; this._confEl.value = "0.25"; this._confEl.style.width = "5rem";
        cL.appendChild(this._confEl); oRow.appendChild(cL);
        const iL = document.createElement("label"); iL.textContent = "IoU ";
        this._iouEl = document.createElement("input");
        this._iouEl.type = "number"; this._iouEl.min = "0"; this._iouEl.max = "1";
        this._iouEl.step = "0.05"; this._iouEl.value = "0.7"; this._iouEl.style.width = "5rem";
        iL.appendChild(this._iouEl); oRow.appendChild(iL);
        root.appendChild(oRow);

        const rRow = document.createElement("div"); rRow.className = "row";
        this._runBtn = document.createElement("button");
        this._runBtn.textContent = "Detect";
        this._runBtn.disabled = true;
        this._runBtn.addEventListener("click", () => { this._runOnce().catch(() => {}); });
        rRow.appendChild(this._runBtn); rRow.appendChild(statusEl);
        root.appendChild(rRow);
        root.appendChild(progressWrap);

        this._resultEl = document.createElement("div"); this._resultEl.className = "row";
        root.appendChild(this._resultEl);
    }

    async _boot() {
        try {
            const bytes = await fetchModel({
                hfRepo: MODEL.hfRepo, artifacts: MODEL.artifacts,
                namespace: MODEL.namespace,
                progress: this._progress, setStatus: this._setStatus,
            });
            this._setStatus("warming ONNX session…");
            this._progress.warm("Warming ONNX Runtime session…");
            await paintYield();
            const labelsBytes = new TextEncoder().encode(JSON.stringify(LABELS_COCO80));
            const svc = await getDetectService();
            await svc.configure({ onnxBytes: bytes.onnx, labelsBytes });
            this._progress.done();
            this._setStatus("ready — choose an image + click Detect");
            this._runBtn.disabled = false;
            emit(this, "cognition-ready", {});
        } catch (err) {
            this._progress.fail();
            this._setStatus(`boot failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "boot" });
            throw err;
        }
    }

    async _runOnce() {
        if (!this._imgEl.files || this._imgEl.files.length === 0) {
            this._setStatus("choose an image first", true); return;
        }
        this._runBtn.disabled = true;
        this._setStatus("detecting…");
        emit(this, "cognition-run-start", {});
        const t0 = performance.now();
        try {
            const file = this._imgEl.files[0];
            const imageBytes = new Uint8Array(await file.arrayBuffer());
            const imageFormat = inferImageFormat(file);
            const svc = await getDetectService();
            const detections = await svc.detect({
                imageBytes, imageFormat,
                options: {
                    confidenceThreshold: Number(this._confEl.value),
                    iouThreshold: Number(this._iouEl.value),
                },
            });
            const ms = performance.now() - t0;

            this._resultEl.replaceChildren();
            if (detections.length === 0) {
                const d = document.createElement("div"); d.className = "label";
                d.textContent = "(no detections)";
                this._resultEl.appendChild(d);
            } else {
                const table = document.createElement("table");
                table.innerHTML = "<thead><tr><th>label</th><th class='p'>conf</th><th>box (x,y,w,h)</th></tr></thead>";
                const tbody = document.createElement("tbody");
                for (const det of detections) {
                    const tr = document.createElement("tr");
                    const lc = document.createElement("td"); lc.textContent = det.label;
                    const sc = document.createElement("td"); sc.className = "p"; sc.textContent = det.confidence.toFixed(3);
                    const bc = document.createElement("td"); bc.textContent =
                        `(${det.box.x.toFixed(0)},${det.box.y.toFixed(0)},${det.box.width.toFixed(0)},${det.box.height.toFixed(0)})`;
                    tr.appendChild(lc); tr.appendChild(sc); tr.appendChild(bc);
                    tbody.appendChild(tr);
                }
                table.appendChild(tbody);
                this._resultEl.appendChild(table);
            }
            this._setStatus(`${detections.length} detection(s) · ${ms.toFixed(0)} ms`);
            emit(this, "cognition-result", { detections, ms });
            return detections;
        } catch (err) {
            // eslint-disable-next-line no-console
            console.error("[cognition-detect] detect failed:", err);
            this._setStatus(`detect failed: ${err.message ?? err}`, true);
            emit(this, "cognition-error", { error: err, phase: "run" });
            throw err;
        } finally {
            this._runBtn.disabled = false;
        }
    }
}

if (!customElements.get("cognition-detect")) {
    customElements.define("cognition-detect", CognitionDetectElement);
}
