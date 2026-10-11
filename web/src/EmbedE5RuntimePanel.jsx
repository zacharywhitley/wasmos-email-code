// M12 intfloat/e5-small-v2 panel — user types text, clicks Embed,
// gets a fixed 384-dim f32 vector. Semantically:
//
//   text → tegmentum:ai/embed.embed(text, task, target-dim) → f32 vector
//
// # Retirement of the jco path (2026-08 migration)
//
// This panel replaces `EmbedE5Panel.jsx`, which drove the workload
// through the jco-transpiled `web/src/embed-e5/embed-e5.partial.js`.
// The user-visible surface is unchanged; only the underlying pipeline
// swapped over to the wasm-cm adopt-mode runtime (see the header in
// `EmbedRuntimePanel.jsx` for the migration rationale).
//
// Same WIT seam as `EmbedRuntimePanel` — the whole point of M12 is that
// a second implementation of `tegmentum:ai/embed` slots in without
// any WIT change. Deltas vs the nomic panel:
//
//   - MODEL_NAME + HF URLs point at intfloat/e5-small-v2;
//   - DEFAULT_TASK is 'query' (matches the M12 reference fixture);
//   - target-dim is disabled (fixed 384 — e5-small-v2 is not a
//     matryoshka model; anything other than 384/None comes back as
//     `Err(InvalidInput)`);
//   - model bundle is ~133 MB fp32 (vs ~500 MB for nomic) so the copy
//     in the "Download from HuggingFace" button reflects that.

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { getEmbedE5Service, provideModelBytes } from './runtime/embed-e5.js';
import {
  clearXetCache,
  fetchModelViaXet,
  probeModelInCache,
  putBytesIntoXet,
} from './runtime/xet-model-fetch.js';

const MODEL_NAME = 'e5-small-v2';
// Model delivery: xet-wasm content-addressed cache (OPFS-backed).
// First run downloads from HuggingFace via cognition-web's HTTP
// origin; subsequent runs read from OPFS by sha256 digest. No
// user-supplied files required for the happy path — file-upload
// stays available as an offline fallback.
const HF_REPO = 'intfloat/e5-small-v2';
const HF_REVISION = 'main';
const MODEL_ARTIFACTS = [
  { runtime: 'onnx', path: 'model.onnx' },
  { runtime: 'tokenizer', path: 'tokenizer.json' },
];
const MODEL_REF = { namespace: 'intfloat', name: 'e5-small-v2', revision: HF_REVISION };
const CACHE_NAMESPACE = 'cognition-e5-small-v2';

// The WIT variant surface is unchanged from M11 (see wit/embed.wit).
// Rendering all four tags in the picker lets the user drive the M12
// reject-at-boundary behaviour interactively — Classification /
// Clustering come back as `Err(Unsupported)`.
const TASKS = ['document', 'query', 'classification', 'clustering'];

// e5-small-v2's fixed dim.
const FIXED_DIM = 384;

const DEFAULT_TEXT = 'The quick brown fox jumps over the lazy dog.';
const DEFAULT_TASK = 'query';

async function readFileAsBytes(file) {
  return new Uint8Array(await file.arrayBuffer());
}

// Reference fixture — see the sibling `EmbedRuntimePanel.jsx` header
// for the fetch-vs-import rationale.
async function loadReferenceFixture() {
  try {
    const res = await fetch('/adopt/embed-e5-reference_embedding.json');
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

export default function EmbedE5RuntimePanel() {
  const [text, setText] = useState(DEFAULT_TEXT);
  const [task, setTask] = useState(DEFAULT_TASK);
  // e5-small-v2 is fixed-dim; the <select> below is disabled so the
  // value stays 'none' (== `target-dim: None` at the WIT boundary).
  const [targetDim] = useState('none');

  const [modelStatus, setModelStatus] = useState('idle');
  const [modelStatusText, setModelStatusText] = useState('Model not loaded.');
  const [modelProgress, setModelProgress] = useState({ received: 0, total: 0 });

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
        // just leaves the panel in "download needed" state so the
        // user can click through.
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
      // Seed the Xet CAS so sibling panels can share the bytes and
      // future work (upload-remembered warm-load) has a persistent
      // key to reach for.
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
      const { embed } = await getEmbedE5Service();
      // targetDim is stuck on 'none' (fixed-dim); pass `undefined` so
      // the WIT `target-dim` stays at `None` per the M12 contract.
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
    a.download = `embedding-e5-${task}-${vector.length}d.json`;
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
        Text → <code>tegmentum:ai/embed.embed()</code> → 384-dim f32 vector
        (fixed dim; not matryoshka). Model: <code>intfloat/e5-small-v2</code>.
        Runs through the composed <code>embed-e5.runtime.wasm</code> component
        via the wasm-cm runtime-guest — same WIT as the M11 nomic panel,
        different trained vocabulary.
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
              Download &amp; cache via Xet (~133 MB, first run only)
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
          <label htmlFor="embed-e5-task">Task</label>
          <select
            id="embed-e5-task"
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
          <label htmlFor="embed-e5-dim">Target dim</label>
          <select
            id="embed-e5-dim"
            value={targetDim}
            disabled
          >
            <option value="none">fixed ({FIXED_DIM})</option>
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
