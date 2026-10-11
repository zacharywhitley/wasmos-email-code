// M17 GLiNER zero-shot NER panel — user types text + comma-separated
// labels, picks a threshold, clicks Extract, gets a list of typed
// character spans. Semantically:
//
//   (text, labels, threshold)
//     → tegmentum:ai/ner.predict-entities
//     → list<{ start, end, label, score }>
//
// # Which checkpoint
//
// The panel targets `onnx-community/gliner_medium-v2.1` — the
// HF-published ONNX bundle of the 293-M-parameter DeBERTa-v3 backbone
// with the `UniEncoderSpanGLiNER` span-classifier head, verbatim of
// `urchade/gliner_medium-v2.1`'s weights but re-exported with
// multiple quantization variants. We pick `model_q4.onnx` (~495 MB,
// 4-bit weights + fp32 activations + fp32 I/O):
//
//   - **Fits the browser wall.** wasm-cm's `list<u8>` marshal
//     for `session.load(bytes)` traps in the browser somewhere between
//     495 and 782 MB (Wall-6 in docs/gliner-wall-1-runtime-block.md).
//     495 MB works reliably.
//   - **Correct spans.** Sig 0.94-0.99 on the four reference entities
//     — within 0.02 of the FP32 baseline. Verified end-to-end via
//     web/scripts/smoke-gliner.mjs on 2026-08-15.
//   - **onnxruntime-web-compatible.** The FP16 variants
//     (model_fp16 / model_q4f16) fail session creation under the
//     wasm build of onnxruntime with a graph-rewrite bug
//     (SimplifiedLayerNormFusion). model_int8 / model_uint8 load
//     but produce bias-only logits regardless of input — same
//     pathology as `gliner`'s own INT8 export.
//
// # First-run model provisioning
//
// The Download button hits HuggingFace directly (~495 MB one-time
// download; cached to OPFS for subsequent visits). No local
// pre-export required. If a user has a proven-good local export they
// can also use the Upload button.

import React, { useEffect, useRef, useState } from 'react';
import { getGlinerService, provideModelBytes } from './runtime/gliner.js';
import {
  clearXetCache,
  fetchModelViaXet,
  probeModelInCache,
  putBytesIntoXet,
} from './runtime/xet-model-fetch.js';

const MODEL_NAME = 'gliner_medium-v2.1';

// Model delivery: xet-wasm content-addressed cache (OPFS-backed).
// First run downloads from HuggingFace via cognition-web's HTTP
// origin; subsequent runs read from OPFS by sha256 digest.
const HF_REPO = 'onnx-community/gliner_medium-v2.1';
const HF_REVISION = 'main';
const MODEL_ARTIFACTS = [
  { runtime: 'onnx', path: 'onnx/model_q4.onnx' },
  { runtime: 'tokenizer', path: 'tokenizer.json' },
];
const MODEL_REF = { namespace: 'onnx-community', name: 'gliner_medium-v2.1', revision: HF_REVISION };
const CACHE_NAMESPACE = 'cognition-gliner_medium-v2.1';

const DEFAULT_TEXT = 'Bill Gates founded Microsoft in Albuquerque in 1975.';
const DEFAULT_LABELS = 'person, organization, location, date';
const DEFAULT_THRESHOLD = 0.5;

async function readFileAsBytes(file) {
  return new Uint8Array(await file.arrayBuffer());
}

async function loadReferenceFixture() {
  try {
    const res = await fetch('/adopt/gliner-reference_gliner.json');
    if (!res.ok) return null;
    const ref = await res.json();
    if (!ref || !Array.isArray(ref.spans)) return null;
    return ref;
  } catch {
    return null;
  }
}

function formatBytes(n) {
  if (!Number.isFinite(n) || n <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB'];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${v.toFixed(v >= 100 ? 0 : 1)} ${units[i]}`;
}

/**
 * Compare predicted spans against a reference fixture. Returns
 * `{ matched, total, missing, extra }` where `matched` is the count of
 * predicted spans that hit a fixture span exactly on
 * `(start, end, label)`; `missing` and `extra` are the diffs. Scores
 * are not compared — INT8 vs fp32 legitimately drift the score bits.
 */
function compareToReference(predicted, reference) {
  if (!reference || !Array.isArray(reference.spans)) return null;
  const keyOf = (s) => `${s.start}-${s.end}-${s.label}`;
  const refKeys = new Set(reference.spans.map(keyOf));
  const predKeys = new Set(predicted.map(keyOf));
  let matched = 0;
  for (const k of predKeys) if (refKeys.has(k)) matched += 1;
  const missing = [...refKeys].filter((k) => !predKeys.has(k));
  const extra = [...predKeys].filter((k) => !refKeys.has(k));
  return { matched, total: refKeys.size, missing, extra };
}

export default function GlinerRuntimePanel() {
  const [text, setText] = useState(DEFAULT_TEXT);
  const [labelsRaw, setLabelsRaw] = useState(DEFAULT_LABELS);
  const [threshold, setThreshold] = useState(DEFAULT_THRESHOLD);

  const [modelStatus, setModelStatus] = useState('idle'); // idle | fetching | ready | error
  const [modelStatusText, setModelStatusText] = useState('Model not loaded.');
  const [modelProgress, setModelProgress] = useState({ received: 0, total: 0 });

  const [isRunning, setRunning] = useState(false);
  const [runError, setRunError] = useState('');
  const [spans, setSpans] = useState(null);
  const [comparison, setComparison] = useState(null);

  const referenceRef = useRef(null);

  const labels = labelsRaw.split(',').map((s) => s.trim()).filter(Boolean);
  const canRun = modelStatus === 'ready' && !isRunning && text.trim().length > 0 && labels.length > 0;

  useEffect(() => {
    let cancelled = false;
    loadReferenceFixture().then((ref) => {
      if (!cancelled) referenceRef.current = ref;
    });
    return () => { cancelled = true; };
  }, []);

  // Bootstrap from Xet cache on mount so returning users get a ready
  // panel without triggering a download.
  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const hit = await probeModelInCache({
          namespace: CACHE_NAMESPACE,
          repo: HF_REPO,
          revision: HF_REVISION,
          artifacts: MODEL_ARTIFACTS,
        });
        if (cancelled || !hit) return;
        await provideModelBytes(MODEL_NAME, {
          onnxBytes: hit.bytesByRuntime.onnx,
          tokenizerBytes: hit.bytesByRuntime.tokenizer,
        });
        if (cancelled) return;
        setModelStatus('ready');
        setModelStatusText(
          `Model ready (Xet cache hit: ${formatBytes(hit.bytesByRuntime.onnx.length)} ONNX, `
            + `${formatBytes(hit.bytesByRuntime.tokenizer.length)} tokenizer).`,
        );
      } catch (err) {
        if (cancelled) return;
        // Cache probe is best-effort — a network / storage error just
        // leaves the panel in "download needed" state.
        // eslint-disable-next-line no-console
        console.warn('cache probe failed:', err);
      }
    })();
    return () => { cancelled = true; };
  }, []);

  async function handleDownload() {
    setModelStatus('fetching');
    setModelStatusText('Resolving via Xet content store…');
    setModelProgress({ received: 0, total: 0 });
    try {
      const { bytesByRuntime } = await fetchModelViaXet({
        namespace: CACHE_NAMESPACE,
        modelRef: MODEL_REF,
        repo: HF_REPO,
        revision: HF_REVISION,
        artifacts: MODEL_ARTIFACTS,
        onProgress: ({ phase, path, received }) => {
          if (phase === 'metadata') {
            setModelStatusText(`Reading HuggingFace metadata for ${path}…`);
          } else if (phase === 'resolve') {
            setModelStatusText(`Downloading ${path} (Xet cache miss)…`);
          } else if (phase === 'resolved' && received) {
            setModelProgress({ received, total: received });
          }
        },
      });
      const modelBytes = bytesByRuntime.onnx;
      const tokenizerBytes = bytesByRuntime.tokenizer;
      setModelStatusText('Warming up ONNX Runtime session…');
      await provideModelBytes(MODEL_NAME, { onnxBytes: modelBytes, tokenizerBytes });
      setModelStatus('ready');
      setModelStatusText(
        `Model ready (${formatBytes(modelBytes.length)} ONNX, `
          + `${formatBytes(tokenizerBytes.length)} tokenizer). Cached in Xet OPFS store.`,
      );
    } catch (err) {
      // eslint-disable-next-line no-console
      console.error('model download failed:', err);
      setModelStatus('error');
      setModelStatusText(`Download failed: ${err && err.message ? err.message : String(err)}`);
    }
  }

  async function handleClearCache() {
    try {
      await clearXetCache(CACHE_NAMESPACE);
      setModelStatus('idle');
      setModelStatusText('Xet cache cleared. Click Download to re-fetch.');
      setModelProgress({ received: 0, total: 0 });
    } catch (err) {
      // eslint-disable-next-line no-console
      console.error('clearXetCache failed:', err);
      setModelStatus('error');
      setModelStatusText(`Cache clear failed: ${err && err.message ? err.message : String(err)}`);
    }
  }

  async function handleUpload(event) {
    const files = Array.from(event.target.files || []);
    if (files.length === 0) return;
    const modelFile = files.find((f) => /\.onnx$/i.test(f.name));
    const tokenizerFile = files.find((f) => /tokenizer\.json$/i.test(f.name));
    if (!modelFile || !tokenizerFile) {
      setModelStatus('error');
      setModelStatusText(
        `Select both a *.onnx file and tokenizer.json. Got: ${files.map((f) => f.name).join(', ')}`,
      );
      return;
    }
    setModelStatus('fetching');
    setModelStatusText(`Reading ${modelFile.name} (${formatBytes(modelFile.size)})…`);
    try {
      const modelBytes = await readFileAsBytes(modelFile);
      const tokenizerBytes = await readFileAsBytes(tokenizerFile);
      const [modelDigest, tokenizerDigest] = await Promise.all([
        putBytesIntoXet({ namespace: CACHE_NAMESPACE, bytes: modelBytes }),
        putBytesIntoXet({ namespace: CACHE_NAMESPACE, bytes: tokenizerBytes }),
      ]);
      setModelStatusText('Warming up ONNX Runtime session…');
      await provideModelBytes(MODEL_NAME, { onnxBytes: modelBytes, tokenizerBytes });
      setModelStatus('ready');
      setModelStatusText(
        `Model ready from upload (${formatBytes(modelBytes.length)} ONNX, `
          + `${formatBytes(tokenizerBytes.length)} tokenizer). Xet: `
          + `${modelDigest.slice(0, 19)}… / ${tokenizerDigest.slice(0, 19)}…`,
      );
    } catch (err) {
      // eslint-disable-next-line no-console
      console.error('local file registration failed:', err);
      setModelStatus('error');
      setModelStatusText(`Upload failed: ${err && err.message ? err.message : String(err)}`);
    }
  }

  async function handleRun() {
    setRunning(true);
    setRunError('');
    setSpans(null);
    setComparison(null);
    try {
      const svc = await getGlinerService();
      const result = await svc.predictEntities(text, labels, threshold);
      setSpans(result);
      const ref = referenceRef.current;
      if (
        ref
        && ref.text === text
        && Array.isArray(ref.labels)
        && ref.labels.length === labels.length
        && ref.labels.every((l, i) => l === labels[i])
        && Math.abs((ref.threshold ?? DEFAULT_THRESHOLD) - threshold) < 1e-6
      ) {
        setComparison(compareToReference(result, ref));
      }
    } catch (err) {
      // eslint-disable-next-line no-console
      console.error('predictEntities failed:', err);
      setRunError(err?.payload?.val || err?.message || String(err));
    } finally {
      setRunning(false);
    }
  }

  function handleDownloadSpans() {
    if (!spans) return;
    const payload = {
      text,
      labels,
      threshold,
      spans,
    };
    const blob = new Blob([JSON.stringify(payload, null, 2)], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = 'gliner-spans.json';
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
    URL.revokeObjectURL(url);
  }

  const progressPct = modelProgress.total > 0
    ? Math.round((modelProgress.received / modelProgress.total) * 100)
    : null;

  return (
    <div className="panel gliner-panel">
      <h2>GLiNER (zero-shot NER) — adopt mode</h2>

      <p className="hint">
        Enter text, list the entity types you want extracted (comma-separated),
        and pick a threshold. The model returns typed character spans.
      </p>

      <section>
        <h3>1. Model provisioning</h3>
        <p className={`status status-${modelStatus}`}>{modelStatusText}</p>
        {modelStatus === 'fetching' && progressPct !== null && (
          <div className="progress">
            <div className="progress-bar" style={{ width: `${progressPct}%` }} />
            <span className="progress-label">
              {formatBytes(modelProgress.received)}
              {modelProgress.total > 0 ? ` / ${formatBytes(modelProgress.total)} (${progressPct}%)` : ''}
            </span>
          </div>
        )}
        <div className="model-actions">
          <button
            type="button"
            onClick={handleDownload}
            disabled={modelStatus === 'fetching'}
            title="Download the INT8 ONNX + tokenizer from HuggingFace via Xet cache"
          >
            Download &amp; cache via Xet
          </button>
          <label className="upload-label">
            <input
              type="file"
              multiple
              accept=".onnx,application/json"
              onChange={handleUpload}
              disabled={modelStatus === 'fetching'}
            />
            Upload local files (model.onnx + tokenizer.json)
          </label>
          {modelStatus === 'ready' && (
            <button
              type="button"
              onClick={handleClearCache}
              title="Wipe the OPFS-backed Xet cache for this model"
            >
              Clear Xet cache
            </button>
          )}
        </div>
      </section>

      <section>
        <h3>2. Input</h3>
        <label>
          Text:
          <textarea
            value={text}
            onChange={(e) => setText(e.target.value)}
            rows={4}
            disabled={isRunning}
          />
        </label>
        <label>
          Labels (comma-separated):
          <input
            type="text"
            value={labelsRaw}
            onChange={(e) => setLabelsRaw(e.target.value)}
            disabled={isRunning}
          />
        </label>
        <label>
          Threshold: <strong>{threshold.toFixed(2)}</strong>
          <input
            type="range"
            min="0"
            max="1"
            step="0.05"
            value={threshold}
            onChange={(e) => setThreshold(Number(e.target.value))}
            disabled={isRunning}
          />
        </label>
        <button
          type="button"
          onClick={handleRun}
          disabled={!canRun}
          title={
            modelStatus !== 'ready'
              ? 'Load model bytes first — see step 1 above ("Upload local files"). The panel needs both the .onnx and tokenizer.json before it can extract.'
              : labels.length === 0
                ? 'Add at least one label (comma-separated)'
                : text.trim().length === 0
                  ? 'Enter some text to extract entities from'
                  : ''
          }
          style={
            !canRun && !isRunning
              ? { opacity: 0.4, cursor: 'not-allowed' }
              : undefined
          }
        >
          {isRunning
            ? 'Extracting…'
            : modelStatus !== 'ready'
              ? '↑ load model bytes first (step 1)'
              : 'Extract entities'}
        </button>
      </section>

      {runError && (
        <section>
          <h3>Error</h3>
          <pre className="error">{runError}</pre>
        </section>
      )}

      {spans && (
        <section>
          <h3>3. Extracted spans ({spans.length})</h3>
          {spans.length === 0 && <p className="hint">No spans above threshold {threshold.toFixed(2)}.</p>}
          {spans.length > 0 && (
            <ul className="spans">
              {spans.map((s, i) => (
                <li key={`${s.start}-${s.end}-${s.label}-${i}`}>
                  <span className="span-label">{s.label}</span>
                  <span className="span-score">{(s.score * 100).toFixed(1)}%</span>
                  <span className="span-range">{s.start}-{s.end}</span>
                  <span className="span-text">"{text.slice(s.start, s.end)}"</span>
                </li>
              ))}
            </ul>
          )}
          <button type="button" onClick={handleDownloadSpans} disabled={!spans}>
            Download spans as JSON
          </button>
          {comparison && (
            <p className="comparison">
              vs. reference fixture: <strong>{comparison.matched}/{comparison.total}</strong> spans
              matched exactly on (start, end, label).
              {comparison.missing.length > 0 && (
                <> Missing: {comparison.missing.join(', ')}.</>
              )}
              {comparison.extra.length > 0 && (
                <> Extra: {comparison.extra.join(', ')}.</>
              )}
            </p>
          )}
        </section>
      )}
    </div>
  );
}
