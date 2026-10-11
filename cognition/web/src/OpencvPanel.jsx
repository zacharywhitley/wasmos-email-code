// OpencvPanel — mirrors the SpeechRuntimePanel.jsx shape in
// cognition/web: boring UI (file input, op picker, canvases, log),
// all real work in ./adopt/opencv.js.
//
// The pipeline is lazy — opencvSession() only fires on the first Run
// click, so the initial paint stays instant. A "Boot check" button
// exercises the boot path in isolation so you can see which stage
// blows up if the full call throws.

import React, { useEffect, useRef, useState } from 'react';
import { decode, encodePng, resize, toGrayscale, canny, bootDiagnostic } from './runtime/opencv.js';

const OPS = [
  { id: 'grayscale', label: 'grayscale' },
  { id: 'canny',     label: 'Canny edges' },
  { id: 'resize',    label: 'resize' },
];

export default function OpencvPanel() {
  const [inputBytes, setInputBytes] = useState(null);
  const [op, setOp] = useState('grayscale');
  const [cannyLow,  setCannyLow]  = useState(80);
  const [cannyHigh, setCannyHigh] = useState(160);
  const [resizeW, setResizeW] = useState(256);
  const [resizeH, setResizeH] = useState(256);

  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState('idle');
  const [error, setError] = useState(false);
  const [log, setLog] = useState([]);
  const [diagStages, setDiagStages] = useState(null);

  const inCanvasRef  = useRef(null);
  const outCanvasRef = useRef(null);

  const push = (line) => setLog((prev) => [...prev.slice(-40), line]);

  async function handleFile(e) {
    const f = e.target.files?.[0];
    if (!f) return;
    const bytes = new Uint8Array(await f.arrayBuffer());
    setInputBytes(bytes);
    await drawEncoded(inCanvasRef.current, bytes);
    push(`loaded ${f.name} (${bytes.length} bytes)`);
  }

  async function handleSample(kind) {
    const bytes = await samplePng(kind);
    setInputBytes(bytes);
    await drawEncoded(inCanvasRef.current, bytes);
    push(`generated sample: ${kind} (${bytes.length} bytes)`);
  }

  async function handleRun() {
    if (!inputBytes) return;
    setBusy(true); setError(false); setStatus('running…');
    const t0 = performance.now();
    try {
      let img = await decode(inputBytes, 'rgba8');
      push(`decoded ${img.width}×${img.height} ${img.format} (${img.pixels.length} px bytes)`);
      switch (op) {
        case 'grayscale':
          img = await toGrayscale(img);
          break;
        case 'canny':
          img = await canny(img, +cannyLow, +cannyHigh);
          break;
        case 'resize':
          img = await resize(img, +resizeW, +resizeH);
          break;
      }
      push(`op '${op}' → ${img.width}×${img.height} ${img.format}`);
      const pngBytes = await encodePng(img);
      await drawEncoded(outCanvasRef.current, pngBytes);
      const dt = (performance.now() - t0).toFixed(0);
      setStatus(`ok · ${pngBytes.length} bytes PNG · ${dt} ms`);
    } catch (e) {
      // eslint-disable-next-line no-console
      console.error('opencv run failed:', e);
      setError(true);
      setStatus(e?.message ?? String(e));
    } finally {
      setBusy(false);
    }
  }

  async function handleBootCheck() {
    setBusy(true); setError(false); setStatus('checking boot…'); setDiagStages(null);
    try {
      const result = await bootDiagnostic();
      setDiagStages(result.stages);
      setError(!result.ok);
      setStatus(result.ok ? 'boot ok' : 'boot failed — see stages');
    } catch (e) {
      setError(true);
      setStatus(e?.message ?? String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <fieldset>
        <legend>Input</legend>
        <input type="file" accept="image/png,image/jpeg" onChange={handleFile} />
        <span className="sep">or</span>
        <button type="button" onClick={() => handleSample('checker')}>checker</button>
        <button type="button" onClick={() => handleSample('gradient')}>gradient</button>
        <button type="button" onClick={() => handleSample('noise')}>noise</button>
      </fieldset>

      <fieldset>
        <legend>Operation</legend>
        {OPS.map((o) => (
          <label key={o.id} className="op-choice">
            <input
              type="radio"
              name="op"
              value={o.id}
              checked={op === o.id}
              onChange={() => setOp(o.id)}
            />
            {o.label}
          </label>
        ))}
        {op === 'canny' && (
          <span className="op-params">
            <label>low <input type="number" min="0" max="255" value={cannyLow} onChange={(e) => setCannyLow(e.target.value)} /></label>
            <label>high <input type="number" min="0" max="255" value={cannyHigh} onChange={(e) => setCannyHigh(e.target.value)} /></label>
          </span>
        )}
        {op === 'resize' && (
          <span className="op-params">
            <label>w <input type="number" min="1" max="4096" value={resizeW} onChange={(e) => setResizeW(e.target.value)} /></label>
            <label>h <input type="number" min="1" max="4096" value={resizeH} onChange={(e) => setResizeH(e.target.value)} /></label>
          </span>
        )}
      </fieldset>

      <div className="actions">
        <button type="button" onClick={handleRun} disabled={busy || !inputBytes}>Run</button>
        <button type="button" onClick={handleBootCheck} disabled={busy}>Boot check</button>
        <span className={`status${error ? ' error' : ''}`}>{status}</span>
      </div>

      <div className="canvas-row">
        <figure><figcaption>input</figcaption><canvas ref={inCanvasRef} /></figure>
        <figure><figcaption>output</figcaption><canvas ref={outCanvasRef} /></figure>
      </div>

      {diagStages && (
        <details open>
          <summary>Boot stages</summary>
          <ol className="stages">
            {diagStages.map((s, i) => (
              <li key={i} className={s.ok ? 'ok' : 'fail'}>
                <span className="stage-name">{s.name}</span>
                {s.detail && <span className="stage-detail"> — {s.detail}</span>}
              </li>
            ))}
          </ol>
        </details>
      )}

      <pre className="log">{log.length ? log.join('\n') : '// log will appear here'}</pre>
    </>
  );
}

// --- helpers ---------------------------------------------------------

async function drawEncoded(canvas, bytes) {
  if (!canvas) return;
  const blob = new Blob([bytes], { type: 'image/png' });
  const url = URL.createObjectURL(blob);
  try {
    const img = await new Promise((res, rej) => {
      const i = new Image();
      i.onload = () => res(i);
      i.onerror = rej;
      i.src = url;
    });
    canvas.width = img.naturalWidth;
    canvas.height = img.naturalHeight;
    canvas.getContext('2d').drawImage(img, 0, 0);
  } finally {
    URL.revokeObjectURL(url);
  }
}

async function samplePng(kind) {
  const c = document.createElement('canvas');
  const [w, h] = kind === 'checker' ? [128, 128] : [256, 256];
  c.width = w; c.height = h;
  const ctx = c.getContext('2d');
  if (kind === 'checker') {
    for (let y = 0; y < h; y += 16)
      for (let x = 0; x < w; x += 16) {
        ctx.fillStyle = (((x + y) / 16) % 2) ? '#111' : '#eee';
        ctx.fillRect(x, y, 16, 16);
      }
  } else if (kind === 'gradient') {
    const g = ctx.createLinearGradient(0, 0, w, h);
    g.addColorStop(0, '#023'); g.addColorStop(0.5, '#f80'); g.addColorStop(1, '#fff');
    ctx.fillStyle = g; ctx.fillRect(0, 0, w, h);
  } else {
    const id = ctx.createImageData(w, h);
    for (let i = 0; i < id.data.length; i += 4) {
      const v = Math.random() * 255 | 0;
      id.data[i] = id.data[i+1] = id.data[i+2] = v; id.data[i+3] = 255;
    }
    ctx.putImageData(id, 0, 0);
  }
  const blob = await new Promise((res) => c.toBlob(res, 'image/png'));
  return new Uint8Array(await blob.arrayBuffer());
}
