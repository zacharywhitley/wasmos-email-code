// M11 nomic-embed-text-v1.5 panel — user types text, picks task +
// target-dim, clicks Embed, gets a fixed-dimensional f32 vector.
// Semantically:
//
//   text → tegmentum:ai/embed.embed(text, task, target-dim) → f32 vector
//
// # Retirement of the jco path (2026-08 migration)
//
// This panel replaces `EmbedPanel.jsx`, which drove the workload
// through the jco-transpiled `web/src/embed/embed.partial.js`. jco is
// being retired project-wide; this panel drives the composed
// `embed.runtime.wasm` component through the wasm-cm runtime-guest
// instead — same pattern speech-adopt uses (see `SpeechRuntimePanel.jsx`).
// The user-visible surface is unchanged: same text field, same task /
// target-dim controls, same HuggingFace-download / file-upload flow,
// same OPFS cache, same cosine-vs-reference readout.
//
// Model provisioning is explicit (unlike the Inflect panel, which
// implicitly fetches ~15 MB from /models/inflect-nano/): the nomic-
// embed-text-v1.5 ONNX weights are ~500 MB fp32, too large to bundle,
// too large to fetch silently. The panel offers two paths:
//
//   1. Download from HuggingFace (with per-byte progress).
//   2. Upload local files (model.onnx + tokenizer.json).
//
// Downloaded bytes are cached in OPFS so subsequent page loads skip
// the fetch. Once bytes are in place, `provideModelBytes(...)` hands
// them to the adopt-mode driver, which mounts them as an in-memory
// WASI preopen (so `inference-provider-ort`'s `std::fs::read` inside
// the wasm world resolves) and pre-warms the ORT session.

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { getEmbedService, provideModelBytes, enableArtifactServiceMode } from './runtime/embed.js';
import {
  clearXetCache,
  fetchModelViaXet,
  probeModelInCache,
  putBytesIntoXet,
} from './runtime/xet-model-fetch.js';

// m5.6 item 3 — `?artifact-service=1` flips the driver over to the
// composed `embed.runtime.artifact-service.wasm` variant (built by
// `web/scripts/build-embed-runtime-artifact-service.mjs`). Same
// input bytes reach the guest via `art::lookup(name).read()` through
// the JS `host:artifact-service` router instead of a WASI preopen;
// byte-transparency is proved by the cosine-similarity readout still
// matching the M11 reference fixture.
const USE_ARTIFACT_SERVICE = typeof window !== 'undefined'
  && new URLSearchParams(window.location.search).has('artifact-service');
if (USE_ARTIFACT_SERVICE) {
  enableArtifactServiceMode();
}

const MODEL_NAME = 'nomic-embed-text-v1.5';
// Model delivery: xet-wasm content-addressed cache (OPFS-backed).
// First run downloads from HuggingFace via cognition-web's HTTP
// origin; subsequent runs read from OPFS by sha256 digest. No
// user-supplied files required for the happy path.
const HF_REPO = 'nomic-ai/nomic-embed-text-v1.5';
const HF_REVISION = 'main';
const MODEL_ARTIFACTS = [
  { runtime: 'onnx', path: 'onnx/model.onnx' },
  { runtime: 'tokenizer', path: 'tokenizer.json' },
];
const MODEL_REF = { namespace: 'nomic-ai', name: 'nomic-embed-text-v1.5', revision: HF_REVISION };
const CACHE_NAMESPACE = 'cognition-nomic-embed-text-v1.5';

const TASKS = ['document', 'query', 'classification', 'clustering'];
const MATRYOSHKA_DIMS = [64, 128, 256, 512, 768];

const DEFAULT_TEXT = 'The quick brown fox jumps over the lazy dog.';
const DEFAULT_TASK = 'document';

async function readFileAsBytes(file) {
  return new Uint8Array(await file.arrayBuffer());
}

// ── Reference fixture (optional) ──────────────────────────────────────
// The M11 nomic reference vector used to be copied into
// `web/src/embed/reference_embedding.json` by the retired
// `build-embed-component.mjs` recipe. The adopt-mode build script
// (`build-embed-runtime.mjs`) copies the same fixture into
// `web/public/adopt/embed-reference_embedding.json` — fetched
// asynchronously so the panel loads whether or not the build script
// has run.

async function loadReferenceFixture() {
  try {
    const res = await fetch('/adopt/embed-reference_embedding.json');
    if (!res.ok) return null;
    const ref = await res.json();
    if (!ref || !Array.isArray(ref.vector)) return null;
    return ref;
  } catch {
    return null;
  }
}

function cosineSimilarity(a, b) {
  if (!a || !b || a.length !== b.length) return null;
  let dot = 0;
  let normA = 0;
  let normB = 0;
  for (let i = 0; i < a.length; i += 1) {
    dot += a[i] * b[i];
    normA += a[i] * a[i];
    normB += b[i] * b[i];
  }
  if (normA === 0 || normB === 0) return 0;
  return dot / (Math.sqrt(normA) * Math.sqrt(normB));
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

export default function EmbedRuntimePanel() {
  const [text, setText] = useState(DEFAULT_TEXT);
  const [task, setTask] = useState(DEFAULT_TASK);
  const [targetDim, setTargetDim] = useState('none');

  // Model provisioning UI state.
  const [modelStatus, setModelStatus] = useState('idle'); // idle | fetching | ready | error
  const [modelStatusText, setModelStatusText] = useState('Model not loaded.');
  const [modelProgress, setModelProgress] = useState({ received: 0, total: 0 });

  // Embed result state.
  const [isEmbedding, setEmbedding] = useState(false);
  const [embedError, setEmbedError] = useState('');
  const [vector, setVector] = useState(null);
  const [cosineToRef, setCosineToRef] = useState(null);

  const referenceRef = useRef(null);

  useEffect(() => {
    let cancelled = false;
    loadReferenceFixture().then((ref) => {
      if (!cancelled) referenceRef.current = ref;
    });
    return () => { cancelled = true; };
  }, []);

  // Try to hydrate from OPFS on mount so a returning user gets a
  // "ready" panel without re-downloading. Uses the same OPFS cache the
  // download button writes to.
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
        // Cache probe is best-effort — a network / storage error
        // just leaves the panel in "download needed" state.
        // eslint-disable-next-line no-console
        console.warn('cache probe failed:', err);
      }
    })();
    return () => { cancelled = true; };
  }, []);

  const canEmbed = modelStatus === 'ready' && !isEmbedding && text.trim().length > 0;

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
            // The `resolve` phase fires BEFORE the store checks OPFS
            // — a cache hit returns instantly on the same call.  Say
            // "Resolving" rather than "Downloading (cache miss)" so
            // a returning user isn't misled into thinking OPFS
            // discarded their bytes when the download button re-runs.
            setModelStatusText(`Resolving ${path} (may hit OPFS or fetch from HF)…`);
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
      setModelStatusText('Upload must include one .onnx file and one tokenizer.json.');
      return;
    }
    setModelStatus('fetching');
    setModelStatusText(`Reading ${modelFile.name} + ${tokenizerFile.name}…`);
    try {
      const [modelBytes, tokenizerBytes] = await Promise.all([
        readFileAsBytes(modelFile),
        readFileAsBytes(tokenizerFile),
      ]);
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
      console.error('upload failed:', err);
      setModelStatus('error');
      setModelStatusText(`Upload failed: ${err && err.message ? err.message : String(err)}`);
    }
  }

  async function handleEmbed() {
    setEmbedding(true);
    setEmbedError('');
    setVector(null);
    setCosineToRef(null);
    try {
      const { embed } = await getEmbedService();
      const targetDimValue = targetDim === 'none' ? undefined : Number(targetDim);
      const { vector: v } = await embed(text, task, targetDimValue);
      setVector(v);

      const ref = referenceRef.current;
      if (
        ref
        && text === ref.text
        && task === ref.task
        && (targetDimValue === undefined || targetDimValue === ref.dim)
      ) {
        const refVec = new Float32Array(ref.vector);
        const compareLen = Math.min(refVec.length, v.length);
        const cos = cosineSimilarity(refVec.slice(0, compareLen), v.slice(0, compareLen));
        setCosineToRef(cos);
      }
    } catch (err) {
      // eslint-disable-next-line no-console
      console.error('embed failed:', err);
      const message = (err && (err.payload?.val || err.message)) || String(err);
      setEmbedError(message);
    } finally {
      setEmbedding(false);
    }
  }

  function handleDownloadVector() {
    if (!vector) return;
    const payload = {
      text,
      task,
      target_dim: targetDim === 'none' ? null : Number(targetDim),
      dim: vector.length,
      vector: Array.from(vector),
    };
    const blob = new Blob([JSON.stringify(payload, null, 2)], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `embedding-${task}-${vector.length}d.json`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
  }

  const previewCount = Math.min(vector?.length ?? 0, 8);
  const previewValues = vector
    ? Array.from(vector.slice(0, previewCount)).map((n) => n.toFixed(6))
    : [];
  const fullVectorPreview = useMemo(() => {
    if (!vector) return '';
    return Array.from(vector).map((n) => n.toFixed(6)).join(' ');
  }, [vector]);

  const progressPct = modelProgress.total > 0
    ? Math.round((modelProgress.received / modelProgress.total) * 100)
    : null;

  return (
    <>
      <p className="subtitle">
        Text → <code>tegmentum:ai/embed.embed()</code> → 768-dim f32 vector
        (matryoshka-truncatable). Model: <code>nomic-embed-text-v1.5</code>.
        {USE_ARTIFACT_SERVICE ? (
          <>
            {' '}Bytes reach the guest via <code>host:artifact-service@0.2.1</code>{' '}
            (<code>?artifact-service=1</code>) —{' '}
            <code>embed.runtime.artifact-service.wasm</code>. Drop the flag for
            the WASI-preopen variant.
          </>
        ) : (
          <>
            {' '}Runs through the composed <code>embed.runtime.wasm</code> component
            via the wasm-cm runtime-guest — same pipeline speech-adopt uses.
          </>
        )}
      </p>

      <div className="model-provision">
        <div className={`status${modelStatus === 'error' ? ' error' : ''}`}>
          {modelStatusText}
        </div>
        {modelStatus === 'fetching' && (
          <div className="progress">
            <div
              className="progress-bar"
              style={{ width: progressPct != null ? `${progressPct}%` : '100%' }}
            />
            <div className="progress-label">
              {progressPct != null
                ? `${progressPct}% — ${formatBytes(modelProgress.received)} / ${formatBytes(modelProgress.total)}`
                : `${formatBytes(modelProgress.received)} received`}
            </div>
          </div>
        )}
        {modelStatus !== 'ready' && modelStatus !== 'fetching' && (
          <div className="model-actions">
            <button type="button" onClick={handleDownload}>
              Download &amp; cache via Xet (~500 MB, first run only)
            </button>
            <label className="upload-btn">
              <span>Upload local files (model.onnx + tokenizer.json)</span>
              <input
                type="file"
                multiple
                accept=".onnx,application/json"
                onChange={handleUpload}
              />
            </label>
          </div>
        )}
        {modelStatus === 'ready' && (
          <div className="model-actions">
            <button type="button" onClick={handleClearCache}>
              Clear Xet cache (force re-download)
            </button>
          </div>
        )}
      </div>

      <div className="row">
        <textarea
          className="grow"
          value={text}
          onChange={(e) => setText(e.target.value)}
          placeholder="Enter text to embed…"
        />
        <button
          className="primary"
          onClick={handleEmbed}
          disabled={!canEmbed}
        >
          {isEmbedding ? 'Working…' : 'Embed'}
        </button>
      </div>

      <div className="advanced">
        <div className="field">
          <label htmlFor="embed-task">Task</label>
          <select
            id="embed-task"
            value={task}
            onChange={(e) => setTask(e.target.value)}
          >
            {TASKS.map((t) => (
              <option key={t} value={t}>{t}</option>
            ))}
          </select>
          <span className="readout" />
        </div>
        <div className="field">
          <label htmlFor="embed-dim">Target dim</label>
          <select
            id="embed-dim"
            value={targetDim}
            onChange={(e) => setTargetDim(e.target.value)}
          >
            <option value="none">full (768)</option>
            {MATRYOSHKA_DIMS.map((d) => (
              <option key={d} value={d}>{d}</option>
            ))}
          </select>
          <span className="readout" />
        </div>
      </div>

      {embedError && (
        <div className="status error">{embedError}</div>
      )}

      {vector && (
        <div className="embed-result">
          <div className="embed-summary">
            <strong>{vector.length}-dim vector</strong>
            {cosineToRef != null && (
              <span className="cosine">
                cosine vs reference fixture: <code>{cosineToRef.toFixed(6)}</code>
              </span>
            )}
            <button type="button" onClick={handleDownloadVector}>Download JSON</button>
          </div>
          <div className="embed-preview" title={fullVectorPreview}>
            first {previewCount}: [{previewValues.join(', ')}
            {vector.length > previewCount ? ', …' : ''}]
            <div className="hint">Hover this line to see the full vector as tooltip.</div>
          </div>
        </div>
      )}
    </>
  );
}
