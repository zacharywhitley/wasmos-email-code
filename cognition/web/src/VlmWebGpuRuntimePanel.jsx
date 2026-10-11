// Browser-tab demo panel for the VLM (image → text) lane.
// Sibling of LlamaWebGpuRuntimePanel — same composed wasm,
// different WIT verbs (run-vlm-generate-start + reused
// run-llm-generate-poll / -cancel).
//
// # What this drives
//
// Consumes `web/public/runtime/ggml-webgpu.runtime.wasm` — the
// same artifact the text-only Llama panel uses.  Provisions two
// GGUFs (text + mmproj) via file upload, decodes a picked image
// into RGB bytes via <canvas>, and streams the completion token
// by token through `web/src/adopt/vlm-webgpu.js`.
//
// # Current status
//
// FIRST-CUT.  Two-file upload + image picker + Generate/Stop
// buttons; xet-cache integration (two-artifact catalog) is a
// follow-on similar to what LlamaWebGpuRuntimePanel gained.

import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  clearXetCache,
  fetchModelViaXet,
  probeModelInCache,
  putBytesIntoXet,
} from './runtime/xet-model-fetch.js';

const DEFAULT_PROMPT = 'What is in this image? <__media__>';
const DEFAULT_MAX_TOKENS = 64;

// SmolVLM's SigLIP vision encoder consumes a fixed 512×512 RGB
// input; other VLM families (Moondream, LLaVA) resize their
// input internally.  The panel resizes any picked image to
// this square via canvas.  A model-specific dropdown could
// widen this later.
const DEFAULT_TARGET_SIZE = 512;

// Canonical VLM presets — each preset defines a HuggingFace
// GGUF repo carrying a text-model GGUF + an mmproj (vision-
// projector) GGUF pair.  Repo/file names follow the ggml-org
// convention: mmproj files are prefixed with `mmproj-` in the
// same repo as the text weights.  A file whose name differs
// from the canonical guess can still be loaded via the file-
// upload fallback below.
const CANONICAL_MODELS = [
  {
    id: 'smolvlm-256m-q8',
    label: 'SmolVLM-256M-Instruct Q8_0',
    hfRepo: 'ggml-org/SmolVLM-256M-Instruct-GGUF',
    textFile: 'SmolVLM-256M-Instruct-Q8_0.gguf',
    mmprojFile: 'mmproj-SmolVLM-256M-Instruct-Q8_0.gguf',
    textBytes: 145_016_608,
    mmprojBytes: 100_000_000,
  },
  {
    id: 'smolvlm-500m-q8',
    label: 'SmolVLM-500M-Instruct Q8_0',
    hfRepo: 'ggml-org/SmolVLM-500M-Instruct-GGUF',
    textFile: 'SmolVLM-500M-Instruct-Q8_0.gguf',
    mmprojFile: 'mmproj-SmolVLM-500M-Instruct-Q8_0.gguf',
    textBytes: 300_000_000,
    mmprojBytes: 200_000_000,
  },
];

function cacheNamespaceFor(model) {
  return `cognition-${model.id}`;
}

function artifactsFor(model) {
  return [
    { runtime: 'text',   path: model.textFile },
    { runtime: 'mmproj', path: model.mmprojFile },
  ];
}

function modelRefFor(model) {
  const [namespace, name] = model.hfRepo.split('/');
  return { namespace, name, revision: 'main' };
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

// Load an image File and rasterize it to a fixed square via
// canvas, returning `{ rgbBytes, width, height }`.  Uses cover
// (aspect-preserving crop) — mtmd's tokenizer expects one image
// tensor of size w×h×3.
async function loadImageAsRgb(file, targetSize) {
  const bitmap = await createImageBitmap(file);
  const canvas = document.createElement('canvas');
  canvas.width = targetSize;
  canvas.height = targetSize;
  const ctx = canvas.getContext('2d', { willReadFrequently: true });
  // Center-crop cover: pick the shortest dimension and center.
  const scale = Math.max(targetSize / bitmap.width, targetSize / bitmap.height);
  const drawW = bitmap.width * scale;
  const drawH = bitmap.height * scale;
  const dx = (targetSize - drawW) / 2;
  const dy = (targetSize - drawH) / 2;
  ctx.drawImage(bitmap, dx, dy, drawW, drawH);
  const { data } = ctx.getImageData(0, 0, targetSize, targetSize);
  // ImageData is RGBA; mtmd wants RGB.  Repack.
  const rgb = new Uint8Array(targetSize * targetSize * 3);
  for (let i = 0, j = 0; i < data.length; i += 4, j += 3) {
    rgb[j] = data[i];
    rgb[j + 1] = data[i + 1];
    rgb[j + 2] = data[i + 2];
  }
  bitmap.close?.();
  return { rgbBytes: rgb, width: targetSize, height: targetSize };
}

export default function VlmWebGpuRuntimePanel() {
  const [selectedModelId, setSelectedModelId] = useState(CANONICAL_MODELS[0].id);
  const [prompt, setPrompt] = useState(DEFAULT_PROMPT);
  const [maxTokens, setMaxTokens] = useState(DEFAULT_MAX_TOKENS);
  const [output, setOutput] = useState('');
  const [status, setStatus] = useState('idle');
  const [error, setError] = useState(null);
  const [substrateReady, setSubstrateReady] = useState(null);
  const [substrateGap, setSubstrateGap] = useState(null);

  const [textGgufBytes, setTextGgufBytes] = useState(null);
  const [textGgufName, setTextGgufName] = useState(null);
  const [mmprojGgufBytes, setMmprojGgufBytes] = useState(null);
  const [mmprojGgufName, setMmprojGgufName] = useState(null);
  const [imageInfo, setImageInfo] = useState(null); // { rgbBytes, width, height, name, previewUrl }

  const [modelStatus, setModelStatus] = useState('idle'); // idle | probing | fetching | ready | error
  const [modelStatusText, setModelStatusText] = useState('Model not loaded.');
  const [ggufSource, setGgufSource] = useState(null); // 'xet' | 'upload' | null

  const abortRef = useRef(null);
  const [streaming, setStreaming] = useState(false);

  const selectedModel = useMemo(
    () => CANONICAL_MODELS.find((m) => m.id === selectedModelId),
    [selectedModelId],
  );

  const modelReady = useMemo(
    () => !!(textGgufBytes && mmprojGgufBytes && imageInfo?.rgbBytes),
    [textGgufBytes, mmprojGgufBytes, imageInfo],
  );

  useEffect(() => {
    let cancelled = false;
    (async () => {
      const gaps = [];
      if (typeof navigator === 'undefined' || !navigator.gpu) {
        gaps.push('navigator.gpu not available (Chrome 113+, Edge 113+, Safari 17.4+ Technology Preview)');
      }
      // JSPI is preferred but not required — the driver falls back to
      // an asyncify-instrumented runtime-guest when
      // `WebAssembly.Suspending` is missing (Firefox, Safari, older
      // Chrome).  Wall-clock is ~30-50% slower on the asyncify path
      // and the runtime-guest fetch is ~2× larger, but the panel
      // works end-to-end.
      try {
        await import('./adopt/vlm-webgpu.js');
      } catch (e) {
        gaps.push(`src/adopt/vlm-webgpu.js missing (${e.message ?? e})`);
      }
      if (cancelled) return;
      setSubstrateGap(gaps.length ? gaps.join('; ') : null);
      setSubstrateReady(gaps.length === 0);
    })();
    return () => { cancelled = true; };
  }, []);

  useEffect(() => () => {
    if (imageInfo?.previewUrl) URL.revokeObjectURL(imageInfo.previewUrl);
  }, [imageInfo]);

  // Cache probe on preset change: check OPFS for both GGUFs
  // before offering download.  Mirrors the LlamaWebGpuRuntimePanel
  // pattern but with two artifacts.
  useEffect(() => {
    if (!substrateReady || !selectedModel) return undefined;
    let cancelled = false;
    (async () => {
      setModelStatus('probing');
      setModelStatusText('Probing OPFS cache…');
      setTextGgufBytes(null);
      setTextGgufName(null);
      setMmprojGgufBytes(null);
      setMmprojGgufName(null);
      setGgufSource(null);
      try {
        const hit = await probeModelInCache({
          namespace: cacheNamespaceFor(selectedModel),
          repo: selectedModel.hfRepo,
          revision: 'main',
          artifacts: artifactsFor(selectedModel),
        });
        if (cancelled) return;
        if (hit?.bytesByRuntime?.text && hit?.bytesByRuntime?.mmproj) {
          setTextGgufBytes(hit.bytesByRuntime.text);
          setTextGgufName(selectedModel.textFile);
          setMmprojGgufBytes(hit.bytesByRuntime.mmproj);
          setMmprojGgufName(selectedModel.mmprojFile);
          setGgufSource('xet');
          setModelStatus('ready');
          setModelStatusText(
            `Model ready (Xet cache hit: `
            + `text ${formatBytes(hit.bytesByRuntime.text.length)}, `
            + `mmproj ${formatBytes(hit.bytesByRuntime.mmproj.length)}).`,
          );
        } else {
          setModelStatus('idle');
          const total = (selectedModel.textBytes ?? 0) + (selectedModel.mmprojBytes ?? 0);
          setModelStatusText(
            `Model not cached (${formatBytes(total)} download on first use).`,
          );
        }
      } catch (err) {
        if (cancelled) return;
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
            setModelStatusText(`Downloading ${path}…`);
          } else if (phase === 'resolved' && received) {
            setModelStatusText(`Downloaded ${formatBytes(received)} of ${path}.`);
          }
        },
      });
      const t = bytesByRuntime.text;
      const m = bytesByRuntime.mmproj;
      if (!t || !m) {
        throw new Error('Xet returned incomplete artifacts (text or mmproj missing).');
      }
      setTextGgufBytes(t);
      setTextGgufName(selectedModel.textFile);
      setMmprojGgufBytes(m);
      setMmprojGgufName(selectedModel.mmprojFile);
      setGgufSource('xet');
      setModelStatus('ready');
      setModelStatusText(
        `Model ready (text ${formatBytes(t.length)}, `
        + `mmproj ${formatBytes(m.length)}). Cached in Xet OPFS.`,
      );
    } catch (err) {
      // eslint-disable-next-line no-console
      console.error('VLM model download failed:', err);
      setModelStatus('error');
      setModelStatusText(`Download failed: ${err.message ?? String(err)}`);
    }
  }

  async function handleClearCache() {
    try {
      await clearXetCache(cacheNamespaceFor(selectedModel));
      setTextGgufBytes(null);
      setTextGgufName(null);
      setMmprojGgufBytes(null);
      setMmprojGgufName(null);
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

  // Best-effort Xet seed — vendored cognition_web_bg.wasm can lack
  // `putBytes`; drift shouldn't fail the upload.
  const seedXet = async (bytes) => {
    try {
      await putBytesIntoXet({
        namespace: cacheNamespaceFor(selectedModel),
        bytes,
      });
    } catch (seedErr) {
      // eslint-disable-next-line no-console
      console.warn('Xet seed failed (non-fatal):', seedErr);
    }
  };

  const handleTextUpload = async (e) => {
    const file = e.target.files?.[0];
    if (!file) return;
    setStatus(`reading ${file.name}…`);
    const bytes = new Uint8Array(await file.arrayBuffer());
    await seedXet(bytes);
    setTextGgufBytes(bytes);
    setTextGgufName(file.name);
    setGgufSource('upload');
    setStatus(`text GGUF loaded (${formatBytes(bytes.length)})`);
  };

  const handleMmprojUpload = async (e) => {
    const file = e.target.files?.[0];
    if (!file) return;
    setStatus(`reading ${file.name}…`);
    const bytes = new Uint8Array(await file.arrayBuffer());
    await seedXet(bytes);
    setMmprojGgufBytes(bytes);
    setMmprojGgufName(file.name);
    setGgufSource('upload');
    setStatus(`mmproj GGUF loaded (${formatBytes(bytes.length)})`);
  };

  const handleImageUpload = async (e) => {
    const file = e.target.files?.[0];
    if (!file) return;
    setStatus(`decoding ${file.name}…`);
    try {
      const { rgbBytes, width, height } = await loadImageAsRgb(file, DEFAULT_TARGET_SIZE);
      const previewUrl = URL.createObjectURL(file);
      setImageInfo({ rgbBytes, width, height, name: file.name, previewUrl });
      setStatus(`image ready (${width}×${height})`);
    } catch (err) {
      setError(`Failed to decode image: ${err.message ?? err}`);
      setStatus('error');
    }
  };

  async function handleGenerate() {
    setError(null);
    setOutput('');
    if (!modelReady) {
      setError('Provide text GGUF, mmproj GGUF, and an image before generating.');
      return;
    }
    const controller = new AbortController();
    abortRef.current = controller;
    setStreaming(true);
    setStatus('booting adopt-lane');
    try {
      const { getVlmWebgpuService, resetVlmWebgpuService } =
        await import('./adopt/vlm-webgpu.js');
      resetVlmWebgpuService();
      const service = await getVlmWebgpuService({
        modelId: `vlm-panel-${textGgufName}`,
        textGgufBytes,
        mmprojGgufBytes,
        onProgress: (evt) => setStatus(evt.stage ?? 'working'),
      });
      setStatus('generating');
      let acc = '';
      let tokenCount = 0;
      const streamStart = performance.now();
      const nextPaint = () => new Promise((r) => requestAnimationFrame(() => r()));
      for await (const piece of service.generateStream({
        prompt,
        imageRgb: imageInfo.rgbBytes,
        imageWidth: imageInfo.width,
        imageHeight: imageInfo.height,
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
      setStatus(controller.signal.aborted
        ? `stopped · ${tokenCount} tokens`
        : `done · ${tokenCount} tokens`);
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
    controller.abort();
    try {
      const { getVlmWebgpuService } = await import('./adopt/vlm-webgpu.js');
      const service = await getVlmWebgpuService({
        modelId: `vlm-panel-${textGgufName}`,
        textGgufBytes,
        mmprojGgufBytes,
      });
      await service.cancelStream();
    } catch (e) {
      // eslint-disable-next-line no-console
      console.warn('cancelStream failed:', e);
    }
  }

  const canGenerate = modelReady && !streaming && prompt.trim().length > 0;
  const canStop = streaming;

  return (
    <section className="runtime-panel vlm-webgpu-panel">
      <h2>VLM (image → text) — adopt-lane</h2>
      <p className="panel-blurb">
        Real llama.cpp + libmtmd multimodal inference through the
        composed <code>ggml-webgpu.runtime.wasm</code> component.
        Provide a text GGUF (e.g. <code>SmolVLM-256M-Instruct
        .gguf</code>), a matching mmproj GGUF (vision projector),
        and an image; the panel resizes to
        {' '}{DEFAULT_TARGET_SIZE}×{DEFAULT_TARGET_SIZE} RGB via
        canvas and hands the bytes to <code>run-vlm-generate-start
        </code>.  Prompt must contain the <code>&lt;__media__&gt;
        </code> marker where the image should splice.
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
              disabled={modelStatus === 'fetching' || streaming}
            >
              {CANONICAL_MODELS.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.label}
                  {' ('}
                  {formatBytes((m.textBytes ?? 0) + (m.mmprojBytes ?? 0))}
                  {' total)'}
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
          </div>
          <div className="panel-status">
            <strong>Model:</strong> {modelStatusText}
            {ggufSource === 'xet' && ' (source: Xet OPFS)'}
            {ggufSource === 'upload' && ' (source: local upload, seeded to Xet)'}
          </div>

          <label>
            Text GGUF (override):
            <input type="file" accept=".gguf" onChange={handleTextUpload} />
            {textGgufName && (
              <span> · {textGgufName} ({formatBytes(textGgufBytes.length)})</span>
            )}
          </label>
          <label>
            mmproj GGUF (override):
            <input type="file" accept=".gguf" onChange={handleMmprojUpload} />
            {mmprojGgufName && (
              <span> · {mmprojGgufName} ({formatBytes(mmprojGgufBytes.length)})</span>
            )}
          </label>
          <label>
            Image:
            <input type="file" accept="image/*" onChange={handleImageUpload} />
            {imageInfo && (
              <span> · {imageInfo.name} ({imageInfo.width}×{imageInfo.height})</span>
            )}
          </label>
          {imageInfo?.previewUrl && (
            <img
              src={imageInfo.previewUrl}
              alt="preview"
              style={{ maxWidth: 256, maxHeight: 256, display: 'block', marginBlock: 8 }}
            />
          )}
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
              {streaming ? 'Generating…' : 'Generate'}
            </button>
            <button onClick={handleStop} disabled={!canStop}>Stop</button>
          </div>
          <div className="panel-status">Status: {status}</div>
          {output && (
            <div className="panel-output">
              <strong>Completion:</strong>
              <pre>{output}</pre>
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
