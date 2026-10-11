// Browser-tab demo panel for the ggml-webgpu adopt-lane composed
// artifact.  Sibling of EmbedRuntimePanel.jsx / SpeechRuntimePanel.jsx —
// same shape (React panel, service-driven, OPFS-cached model, adopt-
// lane driver), different workload (llama.cpp + WebGPU generate loop).
//
// # What this drives
//
// Consumes `web/public/runtime/ggml-webgpu.runtime.wasm` produced by
// `scripts/compose-ggml-webgpu-runtime.sh`.  Wires the
// browser:webgpu@0.9.0 imports through
// `web/src/runtime/webgpu-host-impl.js` +
// `web/src/runtime/ggml-webgpu-lane.js::makeGgmlWebgpuRouter`.
// Serves the GGUF from OPFS via `web/src/runtime/xet-model-fetch.js`
// (same content-addressed cache the embed panels use for ONNX
// weights).
//
// # Cache-first flow
//
// On mount + on model-preset change: `probeModelInCache` reads the
// HF LFS oid for the selected GGUF and looks it up in OPFS.  Hit →
// panel jumps straight to "ready", no download, no user prompt.
// Miss → user clicks Download, which triggers `fetchModelViaXet`
// (HF metadata + streamed download into OPFS via the wasm CAS).
// A file-picker fallback also seeds OPFS via `putBytesIntoXet` for
// users who want to load a local GGUF or one the panel's catalog
// doesn't ship.

import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  clearXetCache,
  fetchModelViaXet,
  probeModelInCache,
  putBytesIntoXet,
} from './runtime/xet-model-fetch.js';

// The GGUFs this panel targets today.  Each 145MB-670MB — user opts
// in explicitly; xet-model-fetch caches after the first pull.  The
// `hfFile` string is the relative path inside the HF repo (matches
// the `path` field wasmos-huggingface-source expects).
const CANONICAL_MODELS = [
  {
    id: 'qwen2.5-0.5b-q8_0',
    label: 'Qwen2.5-0.5B Instruct Q8_0',
    hfRepo: 'Qwen/Qwen2.5-0.5B-Instruct-GGUF',
    hfFile: 'qwen2.5-0.5b-instruct-q8_0.gguf',
    bytes: 435_589_536,
  },
  {
    id: 'tinyllama-1.1b-chat-q4km',
    label: 'TinyLlama 1.1B Chat Q4_K_M',
    hfRepo: 'TheBloke/TinyLlama-1.1B-Chat-v1.0-GGUF',
    hfFile: 'tinyllama-1.1b-chat-v1.0.Q4_K_M.gguf',
    bytes: 668_787_968,
  },
  // `HuggingFaceTB/SmolLM2-135M-Instruct-GGUF` was gated as of
  // 2026-09-30 — `curl -sI` on its tree endpoint returns 401.
  // Dropped from the panel presets; add back once the repo is
  // ungated or once the panel wires an HF-token input.
];

const PROMPT_PLACEHOLDER = 'The capital of France is';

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

// One OPFS namespace per canonical model — matches the pattern
// EmbedRuntimePanel uses (`cognition-<model-name>`).  Keeps caches
// isolated so clearing one model's bytes doesn't touch another.
function cacheNamespaceFor(model) {
  return `cognition-${model.id}`;
}

// Each canonical model ships one artifact, keyed 'gguf' so the
// manifest's `constraints.runtime` filter picks it up during resolve.
function artifactsFor(model) {
  return [{ runtime: 'gguf', path: model.hfFile }];
}

function modelRefFor(model) {
  const [namespace, name] = model.hfRepo.split('/');
  return { namespace, name, revision: 'main' };
}

export default function LlamaWebGpuRuntimePanel() {
  const [selectedModelId, setSelectedModelId] = useState(CANONICAL_MODELS[0].id);
  const [prompt, setPrompt] = useState(PROMPT_PLACEHOLDER);
  const [maxTokens, setMaxTokens] = useState(32);
  const [output, setOutput] = useState('');
  const [status, setStatus] = useState('idle');
  const [error, setError] = useState(null);
  const [substrateReady, setSubstrateReady] = useState(null); // null=probing, true, false
  const [substrateGap, setSubstrateGap] = useState(null);

  // Model provisioning state — mirrors EmbedRuntimePanel.
  const [modelStatus, setModelStatus] = useState('idle'); // idle | probing | fetching | ready | error
  const [modelStatusText, setModelStatusText] = useState('Model not loaded.');
  const [ggufBytes, setGgufBytes] = useState(null);
  const [ggufSource, setGgufSource] = useState(null); // 'xet' | 'upload' | null

  // Track the last-loaded modelId so the service resets when the
  // selected preset changes out from under it.
  const loadedModelIdRef = useRef(null);

  const selectedModel = useMemo(
    () => CANONICAL_MODELS.find((m) => m.id === selectedModelId),
    [selectedModelId],
  );

  // Substrate probe (WebGPU + adopt-lane driver import) — runs once.
  useEffect(() => {
    let cancelled = false;
    (async () => {
      const gaps = [];
      if (typeof navigator === 'undefined' || !navigator.gpu) {
        gaps.push('navigator.gpu not available (Chrome 113+ required for WebGPU)');
      }
      // JSPI is preferred; the driver falls back to an asyncify-
      // instrumented runtime-guest when `WebAssembly.Suspending` is
      // missing (Firefox, Safari, older Chrome).  Wall-clock is
      // ~30-50% slower on the asyncify path.
      try {
        await import('./adopt/llama-webgpu.js');
      } catch (e) {
        gaps.push(`src/adopt/llama-webgpu.js missing — run scripts/compose-ggml-webgpu-runtime.sh (${e.message ?? e})`);
      }
      if (cancelled) return;
      setSubstrateGap(gaps.length ? gaps.join('; ') : null);
      setSubstrateReady(gaps.length === 0);
    })();
    return () => { cancelled = true; };
  }, []);

  // Cache probe on selection: check OPFS for the GGUF before offering
  // download.  Same pattern as EmbedRuntimePanel — a returning user
  // whose bytes are already in OPFS gets a ready panel with no
  // prompt.
  useEffect(() => {
    if (!substrateReady || !selectedModel) return undefined;
    let cancelled = false;
    (async () => {
      setModelStatus('probing');
      setModelStatusText('Probing OPFS cache…');
      setGgufBytes(null);
      setGgufSource(null);
      try {
        const hit = await probeModelInCache({
          namespace: cacheNamespaceFor(selectedModel),
          repo: selectedModel.hfRepo,
          revision: 'main',
          artifacts: artifactsFor(selectedModel),
        });
        if (cancelled) return;
        if (hit && hit.bytesByRuntime && hit.bytesByRuntime.gguf) {
          setGgufBytes(hit.bytesByRuntime.gguf);
          setGgufSource('xet');
          setModelStatus('ready');
          setModelStatusText(
            `Model ready (Xet cache hit: ${formatBytes(hit.bytesByRuntime.gguf.length)}).`,
          );
        } else {
          setModelStatus('idle');
          setModelStatusText(
            `Model not cached (${formatBytes(selectedModel.bytes)} download on first use).`,
          );
        }
      } catch (err) {
        if (cancelled) return;
        // Cache probe is best-effort — a network / storage error
        // just leaves the panel in "download needed" state.
        // eslint-disable-next-line no-console
        console.warn('cache probe failed:', err);
        setModelStatus('idle');
        setModelStatusText(
          `Model not cached (probe failed: ${err.message ?? err}).`,
        );
      }
    })();
    return () => { cancelled = true; };
  }, [substrateReady, selectedModelId]);

  async function handleDownload() {
    setModelStatus('fetching');
    setModelStatusText('Resolving via Xet content store…');
    try {
      const { bytesByRuntime } = await fetchModelViaXet({
        namespace: cacheNamespaceFor(selectedModel),
        modelRef: modelRefFor(selectedModel),
        repo: selectedModel.hfRepo,
        revision: 'main',
        artifacts: artifactsFor(selectedModel),
        onProgress: ({ phase, path, received }) => {
          if (phase === 'metadata') {
            setModelStatusText(`Reading HuggingFace metadata for ${path}…`);
          } else if (phase === 'resolve') {
            setModelStatusText(`Downloading ${path} (Xet cache miss)…`);
          } else if (phase === 'resolved' && received) {
            setModelStatusText(`Downloaded ${formatBytes(received)} of ${path}.`);
          }
        },
      });
      const bytes = bytesByRuntime.gguf;
      setGgufBytes(bytes);
      setGgufSource('xet');
      setModelStatus('ready');
      setModelStatusText(
        `Model ready (${formatBytes(bytes.length)} GGUF). Cached in Xet OPFS store.`,
      );
    } catch (err) {
      // eslint-disable-next-line no-console
      console.error('model download failed:', err);
      setModelStatus('error');
      setModelStatusText(`Download failed: ${err.message ?? String(err)}`);
    }
  }

  async function handleClearCache() {
    try {
      await clearXetCache(cacheNamespaceFor(selectedModel));
      setGgufBytes(null);
      setGgufSource(null);
      setModelStatus('idle');
      setModelStatusText('Xet cache cleared. Click Download to re-fetch.');
    } catch (err) {
      // eslint-disable-next-line no-console
      console.error('clearXetCache failed:', err);
      setModelStatus('error');
      setModelStatusText(`Cache clear failed: ${err.message ?? String(err)}`);
    }
  }

  async function handleUpload(event) {
    const file = event.target.files?.[0];
    if (!file) return;
    setModelStatus('fetching');
    setModelStatusText(`Reading ${file.name}…`);
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      // Bytes always in hand — seeding Xet is a warm-load
      // optimization, not a correctness gate.  Best-effort seed so
      // an OPFS/CAS regression can't block the generate path.
      let seededDigest = null;
      try {
        seededDigest = await putBytesIntoXet({
          namespace: cacheNamespaceFor(selectedModel),
          bytes,
        });
      } catch (seedErr) {
        // eslint-disable-next-line no-console
        console.warn('Xet seed failed (non-fatal):', seedErr);
      }
      setGgufBytes(bytes);
      setGgufSource('upload');
      setModelStatus('ready');
      setModelStatusText(
        seededDigest
          ? `Model ready from upload (${formatBytes(bytes.length)}). Xet: ${seededDigest.slice(0, 19)}…`
          : `Model ready from upload (${formatBytes(bytes.length)}). Xet seed skipped.`,
      );
    } catch (err) {
      // eslint-disable-next-line no-console
      console.error('upload failed:', err);
      setModelStatus('error');
      setModelStatusText(`Upload failed: ${err.message ?? String(err)}`);
    }
  }

  // AbortController for the active stream — held in a ref so a
  // re-render during streaming doesn't clobber the live
  // controller.  `streaming` is a paired state flag so the Stop
  // button's `disabled` prop responds to lifecycle changes.
  const abortRef = useRef(null);
  const [streaming, setStreaming] = useState(false);
  const canGenerate = modelStatus === 'ready'
    && ggufBytes
    && !streaming
    && prompt.trim().length > 0;
  const canStop = streaming;

  async function handleGenerate() {
    setError(null);
    setOutput('');
    if (!ggufBytes) {
      setError('Model not ready — download or upload a GGUF first.');
      return;
    }
    const controller = new AbortController();
    abortRef.current = controller;
    setStreaming(true);
    setStatus('booting adopt-lane');
    try {
      const { getLlamaWebgpuService, resetLlamaWebgpuService } =
        await import('./adopt/llama-webgpu.js');
      // Force rebuild whenever the modelId changed since last generate.
      if (loadedModelIdRef.current !== selectedModelId) {
        resetLlamaWebgpuService();
        loadedModelIdRef.current = selectedModelId;
      }
      const service = await getLlamaWebgpuService({
        modelId: selectedModel.id,
        ggufBytes,
        onProgress: (evt) => setStatus(evt.stage ?? 'working'),
      });
      setStatus('generating');
      // Stream one token per WIT crossing so the UI updates as
      // the model decodes.  React 19 batches setState calls made
      // across microtasks — including those chained by awaits.
      // Yield to a paint frame after each setOutput so the DOM
      // actually reflects the growing completion before we
      // dispatch the next poll.
      let acc = '';
      let tokenCount = 0;
      const streamStart = performance.now();
      const nextPaint = () => new Promise((r) => requestAnimationFrame(() => r()));
      for await (const piece of service.generateStream(prompt, {
        maxTokens,
        signal: controller.signal,
      })) {
        acc += piece;
        tokenCount += 1;
        if (tokenCount === 1) {
          const ttfp = Math.round(performance.now() - streamStart);
          setStatus(`streaming (first token in ${ttfp}ms)`);
        }
        setOutput(acc);
        // eslint-disable-next-line no-await-in-loop
        await nextPaint();
      }
      if (controller.signal.aborted) {
        setStatus(`stopped · ${tokenCount} tokens`);
      } else {
        setStatus(`done · ${tokenCount} tokens`);
      }
    } catch (e) {
      setError(e.message ?? String(e));
      setStatus('error');
    } finally {
      if (abortRef.current === controller) abortRef.current = null;
      setStreaming(false);
    }
  }

  async function handleStop() {
    const controller = abortRef.current;
    if (!controller) return;
    setStatus('stopping…');
    // Signal the JS-side for-await loop first so it stops
    // dispatching new poll invokes...
    controller.abort();
    // ...then wire an out-of-band cancel to the guest so any
    // already-dispatched poll completes fast (session_cleanup
    // makes the next poll return `none` immediately).
    try {
      const { getLlamaWebgpuService } =
        await import('./adopt/llama-webgpu.js');
      const service = await getLlamaWebgpuService({
        modelId: selectedModel.id,
        ggufBytes,
      });
      await service.cancelStream();
    } catch (e) {
      // eslint-disable-next-line no-console
      console.warn('cancelStream failed:', e);
    }
  }

  return (
    <section className="runtime-panel llama-webgpu-panel">
      <h2>Llama-on-WebGPU (adopt-lane)</h2>
      <p className="panel-blurb">
        Real llama.cpp inference through the composed
        <code> ggml-webgpu.runtime.wasm </code>
        component — WebGPU-accelerated matmul, GGUF weights from OPFS,
        greedy token generation.  Substrate closure baseline:
        cognition@d8ac14f3 (see <code>docs/bench-snapshots/
        ggml-webgpu-2026-09-28-gguf-substrate.json</code>).
      </p>

      {substrateReady === null && (
        <div className="panel-status">Probing substrate…</div>
      )}
      {substrateReady === false && (
        <div className="panel-status panel-error">
          <strong>Substrate not ready:</strong>
          <ul>
            {substrateGap.split('; ').map((g, i) => (
              <li key={i}>{g}</li>
            ))}
          </ul>
        </div>
      )}
      {substrateReady === true && (
        <>
          <label>
            Model preset:
            <select
              value={selectedModelId}
              onChange={(e) => setSelectedModelId(e.target.value)}
              disabled={modelStatus === 'fetching' || status === 'generating'}
            >
              {CANONICAL_MODELS.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.label} ({formatBytes(m.bytes)})
                </option>
              ))}
            </select>
          </label>

          <div className="panel-model-controls">
            <button
              onClick={handleDownload}
              disabled={modelStatus === 'fetching' || modelStatus === 'ready' || modelStatus === 'probing'}
            >
              {modelStatus === 'fetching' ? 'Downloading…' : 'Download to OPFS'}
            </button>
            <button
              onClick={handleClearCache}
              disabled={modelStatus === 'fetching' || modelStatus === 'probing'}
            >
              Clear cache
            </button>
            <label className="panel-upload">
              or upload local .gguf:
              <input
                type="file"
                accept=".gguf"
                onChange={handleUpload}
                disabled={modelStatus === 'fetching'}
              />
            </label>
          </div>
          <div className="panel-status">
            <strong>Model:</strong> {modelStatusText}
            {ggufSource === 'xet' && ' (source: Xet OPFS)'}
            {ggufSource === 'upload' && ' (source: local upload, seeded to Xet)'}
          </div>

          <label>
            Prompt:
            <textarea
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
              rows={3}
              cols={60}
            />
          </label>
          <label>
            Max tokens:
            <input
              type="number"
              value={maxTokens}
              min={1}
              max={512}
              onChange={(e) => setMaxTokens(parseInt(e.target.value, 10))}
            />
          </label>
          <div className="panel-generate-controls">
            <button onClick={handleGenerate} disabled={!canGenerate}>
              {status === 'generating' ? 'Generating…' : 'Generate'}
            </button>
            <button onClick={handleStop} disabled={!canStop}>
              Stop
            </button>
          </div>
          <div className="panel-status">Status: {status}</div>
          {output && (
            <div className="panel-output">
              <strong>Completion:</strong>
              <pre>{prompt}{output}</pre>
            </div>
          )}
          {error && (
            <div className="panel-error">
              <strong>Error:</strong>
              <pre>{error}</pre>
            </div>
          )}
        </>
      )}
    </section>
  );
}
