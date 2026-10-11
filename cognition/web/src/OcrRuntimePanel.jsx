// OCR panel — CRAFT text-detect + TrOCR recognize pipeline through
// the Wit-components path (ocr.wit-composed.wasm).  Composed guest
// loads three bundles (/models/craft, /models/trocr-encoder,
// /models/trocr-decoder) through wasi:filesystem via wasmos:browser/opfs.
//
// The guest exports `tegmentum:ai/vision`; detect() emits one
// Detection per text region, with `label` = recognized text and
// `box` = source-space bbox.  Panel renders bbox + overlay text.

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { metrics, formatRun } from './runtime/metrics.js';

const REF = 'cognition://ocr/craft+trocr-small-printed';

function inferImageFormat(file) {
    const n = (file.name || '').toLowerCase();
    if (n.endsWith('.png')) return 'png';
    if (n.endsWith('.webp')) return 'webp';
    const t = (file.type || '').toLowerCase();
    if (t.includes('png')) return 'png';
    if (t.includes('webp')) return 'webp';
    return 'jpeg';
}

async function drawEncoded(canvas, bytes) {
    const url = URL.createObjectURL(new Blob([bytes]));
    try {
        const img = await new Promise((res, rej) => {
            const el = new Image();
            el.onload = () => res(el); el.onerror = rej; el.src = url;
        });
        canvas.width = img.naturalWidth;
        canvas.height = img.naturalHeight;
        canvas.getContext('2d').drawImage(img, 0, 0);
    } finally {
        URL.revokeObjectURL(url);
    }
}

function drawRegions(canvas, detections) {
    const ctx = canvas.getContext('2d');
    const W = canvas.width;
    const H = canvas.height;
    const scale = Math.max(1, W / 800);
    ctx.lineWidth = Math.max(2, 2 * scale);
    ctx.font = `${Math.round(14 * scale)}px system-ui, sans-serif`;
    ctx.textBaseline = 'top';
    for (const d of detections) {
        // detect-component emits normalised [0,1] coords.
        const bx = d.box.x * W;
        const by = d.box.y * H;
        const bw = d.box.width * W;
        const bh = d.box.height * H;
        ctx.strokeStyle = '#2ecc71';
        ctx.strokeRect(bx, by, bw, bh);
        const label = d.label ?? '';
        if (!label) continue;
        const metricsText = ctx.measureText(label);
        const textH = (metricsText.actualBoundingBoxAscent ?? 10) + (metricsText.actualBoundingBoxDescent ?? 4);
        const padX = Math.round(4 * scale);
        const padY = Math.round(2 * scale);
        const labelW = metricsText.width + padX * 2;
        const labelH = textH + padY * 2;
        let labelY = by - labelH;
        if (labelY < 0) labelY = by + 2;
        ctx.fillStyle = 'rgba(46,204,113,0.9)';
        ctx.fillRect(bx, labelY, labelW, labelH);
        ctx.fillStyle = 'black';
        ctx.fillText(label, bx + padX, labelY + padY);
    }
}

export default function OcrRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [detections, setDetections] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [lastRun, setLastRun] = useState(null);
    const inputCanvasRef = useRef(null);
    const outputCanvasRef = useRef(null);
    const imageFileRef = useRef(null);

    useEffect(() => metrics.subscribe(() => setLastRun(metrics.lastRun())), []);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null);
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress('ready');
            setStatus('idle');
        } catch (e) {
            console.error('ocr: load failed', e);
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        imageFileRef.current = file;
        setDetections(null); setRunMs(null); setError('');
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            await drawEncoded(inputCanvasRef.current, bytes);
            await drawEncoded(outputCanvasRef.current, bytes);
        } catch (err) {
            setError(`image load failed: ${err.message ?? err}`);
        }
    }

    async function runOcr() {
        if (!model) { setError('load the model first'); return; }
        const file = imageFileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setDetections(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const dets = await model.detect(bytes, inferImageFormat(file), {});
            setDetections(dets);
            setRunMs(performance.now() - t0);
            await drawEncoded(outputCanvasRef.current, bytes);
            drawRegions(outputCanvasRef.current, dets);
            setStatus('idle');
        } catch (e) {
            console.error('ocr: run failed', e);
            setError(`ocr failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>OCR (CRAFT text-detect + TrOCR recognize · WIT path)</h2>
            <p className="label">
                Two-stage OCR pipeline through <code>ocr.wit-composed.wasm</code>.  CRAFT
                (<code>inference4j/craft-mlt-25k</code>, ~81 MB) emits per-region bboxes; TrOCR-small-printed
                (<code>Xenova/trocr-small-printed</code>, ~62 MB quantized encoder+decoder) recognizes each
                region into text.  Guest reads three bundles through wasi:filesystem — the facade stages them
                in-memory via <code>wasmos:browser/opfs</code>.
            </p>

            <div className="row">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load model')}
                </button>
                <span className="label">{progress}</span>
            </div>

            <div className="row">
                <input type="file" accept="image/jpeg,image/png,image/webp" onChange={handleFile} />
            </div>

            <div className="row inline">
                <button onClick={runOcr} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Reading…' : 'Read text'}
                </button>
                {runMs != null && (
                    <span className="label">{detections?.length ?? 0} region(s) · {runMs.toFixed(0)} ms</span>
                )}
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            <div className="row" style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: '1rem' }}>
                <figure>
                    <figcaption>input</figcaption>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
                </figure>
                <figure>
                    <figcaption>output</figcaption>
                    <canvas ref={outputCanvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
                </figure>
            </div>

            {detections && detections.length > 0 && (
                <table style={{ marginTop: '1rem', borderCollapse: 'collapse' }}>
                    <thead><tr>
                        <th style={{ textAlign: 'left', paddingRight: '1rem' }}>text</th>
                        <th style={{ textAlign: 'right' }}>confidence</th>
                    </tr></thead>
                    <tbody>
                        {detections.map((d, i) => (
                            <tr key={i}>
                                <td style={{ fontFamily: 'system-ui, sans-serif' }}>{d.label}</td>
                                <td style={{ textAlign: 'right', fontVariantNumeric: 'tabular-nums' }}>
                                    {d.confidence?.toFixed(3) ?? '—'}
                                </td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}

            {lastRun && lastRun.ref === REF && (
                <details className="row">
                    <summary className="label">time-to-first-inference breakdown</summary>
                    <pre style={{ background: '#f6f6f6', color: '#222', padding: '0.5rem', fontSize: '0.85em', overflow: 'auto' }}>{formatRun(lastRun)}</pre>
                </details>
            )}
        </div>
    );
}
