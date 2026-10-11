// Semantic segmentation panel through the Wit-components path.  Uses
// `cognition.load('onnx-community/segformer-b0-finetuned-ade-512-512')`
// to fetch + materialise a SegFormer-b0 ADE20k model (the family
// segment-component targets: 512×512 pixel_values input, [N, C, H, W]
// logits output, ImageNet mean/std).

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { metrics, formatRun } from './runtime/metrics.js';
import { startWebcamLoop } from './webcam.js';

const REF = 'Xenova/segformer-b0-finetuned-ade-512-512';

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
        return { width: img.naturalWidth, height: img.naturalHeight };
    } finally {
        URL.revokeObjectURL(url);
    }
}

function hueFor(label) {
    let h = 0;
    for (const c of label) h = (h * 31 + c.charCodeAt(0)) % 360;
    return h;
}

function drawMaskOverlay(canvas, segmentResults) {
    const ctx = canvas.getContext('2d');
    const W = canvas.width;
    const H = canvas.height;
    // For each mask: light-alpha fill so the image stays readable
    // even when a dominant class (wall/sky) covers most pixels, +
    // a crisp 1-px outline so boundaries are visible.  Boundary is
    // detected by any pixel whose 4-neighbors cross the mask.
    for (const r of segmentResults) {
        const m = r.mask;
        const bits = (m.tag === 'bitmap') ? m.val : null;
        if (!bits) continue;
        const mw = bits.width;
        const mh = bits.height;
        const data = bits.data;
        if (!mw || !mh || !data?.length) continue;
        const h = hueFor(r.label ?? '?');
        const [red, grn, blu] = hslToRgb(h, 0.85, 0.5);

        const fill = ctx.createImageData(W, H);
        const edge = ctx.createImageData(W, H);
        for (let y = 0; y < H; y++) {
            const sy = Math.min(mh - 1, Math.floor(y * mh / H));
            for (let x = 0; x < W; x++) {
                const sx = Math.min(mw - 1, Math.floor(x * mw / W));
                const hit = data[sy * mw + sx];
                if (!hit) continue;
                const i = (y * W + x) * 4;
                // Light fill (~16% opacity) — keep the image legible.
                fill.data[i] = red;
                fill.data[i + 1] = grn;
                fill.data[i + 2] = blu;
                fill.data[i + 3] = 40;
                // Boundary: any neighbor in canvas-space maps to a
                // mask-space pixel that's clear.  Sample the four
                // mask-space neighbors directly.
                const edgeHit =
                    (sx > 0        && !data[sy * mw + sx - 1]) ||
                    (sx < mw - 1   && !data[sy * mw + sx + 1]) ||
                    (sy > 0        && !data[(sy - 1) * mw + sx]) ||
                    (sy < mh - 1   && !data[(sy + 1) * mw + sx]);
                if (edgeHit) {
                    edge.data[i] = red;
                    edge.data[i + 1] = grn;
                    edge.data[i + 2] = blu;
                    edge.data[i + 3] = 230;
                }
            }
        }
        const offFill = new OffscreenCanvas(W, H);
        offFill.getContext('2d').putImageData(fill, 0, 0);
        ctx.drawImage(offFill, 0, 0);
        const offEdge = new OffscreenCanvas(W, H);
        offEdge.getContext('2d').putImageData(edge, 0, 0);
        ctx.drawImage(offEdge, 0, 0);
    }

    // Legend bar: label chips at the bottom of the canvas so the
    // user can match color → class.
    const chipH = Math.max(18, Math.round(H / 30));
    ctx.font = `${Math.round(chipH * 0.6)}px system-ui, sans-serif`;
    ctx.textBaseline = 'middle';
    let xCursor = 6;
    const yChip = H - chipH - 6;
    for (const r of segmentResults) {
        const label = r.label ?? '?';
        const h = hueFor(label);
        const [red, grn, blu] = hslToRgb(h, 0.85, 0.5);
        const text = `${label}${r.score != null ? ` ${(r.score * 100).toFixed(0)}%` : ''}`;
        const metrics = ctx.measureText(text);
        const chipW = metrics.width + chipH + 10;
        if (xCursor + chipW > W - 6) break; // ran out of room
        ctx.fillStyle = `rgba(0,0,0,0.55)`;
        ctx.fillRect(xCursor, yChip, chipW, chipH);
        ctx.fillStyle = `rgb(${red}, ${grn}, ${blu})`;
        ctx.fillRect(xCursor + 4, yChip + 4, chipH - 8, chipH - 8);
        ctx.fillStyle = 'white';
        ctx.fillText(text, xCursor + chipH, yChip + chipH / 2);
        xCursor += chipW + 4;
    }
}

function hslToRgb(h, s, l) {
    const c = (1 - Math.abs(2 * l - 1)) * s;
    const hh = h / 60;
    const x = c * (1 - Math.abs(hh % 2 - 1));
    let r = 0, g = 0, b = 0;
    if (hh < 1) { r = c; g = x; }
    else if (hh < 2) { r = x; g = c; }
    else if (hh < 3) { g = c; b = x; }
    else if (hh < 4) { g = x; b = c; }
    else if (hh < 5) { r = x; b = c; }
    else { r = c; b = x; }
    const m = l - c / 2;
    return [Math.round((r + m) * 255), Math.round((g + m) * 255), Math.round((b + m) * 255)];
}

export default function SegmentRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [segments, setSegments] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [lastRun, setLastRun] = useState(null);
    const [threshold, setThreshold] = useState(0.5);
    const [webcamOn, setWebcamOn] = useState(false);
    const inputCanvasRef = useRef(null);
    const outputCanvasRef = useRef(null);
    const imageFileRef = useRef(null);
    const videoRef = useRef(null);
    const webcamSessionRef = useRef(null);

    useEffect(() => metrics.subscribe(() => {
        setLastRun(metrics.lastRun());
    }), []);

    async function loadModel() {
        setStatus('loading'); setError('');
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress('ready');
            setStatus('idle');
        } catch (e) {
            console.error('segment: load failed', e);
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        imageFileRef.current = file;
        setSegments(null); setRunMs(null); setError('');
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            await drawEncoded(inputCanvasRef.current, bytes);
            await drawEncoded(outputCanvasRef.current, bytes);
        } catch (err) {
            setError(`image load failed: ${err.message ?? err}`);
        }
    }

    async function startWebcam() {
        if (!model) { setError('load the model first'); return; }
        setError('');
        webcamSessionRef.current = startWebcamLoop({
            video: videoRef.current,
            intervalMs: 500, // segment is slow — 2 fps max
            format: 'jpeg',
            quality: 0.85,
            onFrame: async (bytes) => {
                const t0 = performance.now();
                const results = await model.segment(bytes, 'jpeg', {
                    prompts: [],
                    maskFormat: 'bitmap',
                    scoreThreshold: Number(threshold),
                });
                setSegments(results);
                setRunMs(performance.now() - t0);
                const video = videoRef.current;
                const out = outputCanvasRef.current;
                out.width = video.videoWidth; out.height = video.videoHeight;
                out.getContext('2d').drawImage(video, 0, 0);
                drawMaskOverlay(out, results);
                // Also show the raw frame on the input canvas.
                const inp = inputCanvasRef.current;
                inp.width = video.videoWidth; inp.height = video.videoHeight;
                inp.getContext('2d').drawImage(video, 0, 0);
            },
        });
        setWebcamOn(true);
    }

    function stopWebcam() {
        webcamSessionRef.current?.stop();
        webcamSessionRef.current = null;
        setWebcamOn(false);
    }

    async function runSegment() {
        if (!model) { setError('load the model first'); return; }
        const file = imageFileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setSegments(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const results = await model.segment(bytes, inferImageFormat(file), {
                prompts: [],
                maskFormat: 'bitmap',
                scoreThreshold: Number(threshold),
            });
            const ms = performance.now() - t0;
            setSegments(results);
            setRunMs(ms);
            await drawEncoded(outputCanvasRef.current, bytes);
            drawMaskOverlay(outputCanvasRef.current, results);
            setStatus('idle');
        } catch (e) {
            console.error('segment: run failed', e);
            setError(`segment failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Segment (SegFormer-b0 · ADE20k · WIT path)</h2>
            <p className="label">
                Semantic segmentation through <code>segment.wit-composed.wasm</code> + SegFormer-b0 trained
                on ADE20k (150 classes).  Model fetched via <code>cognition.load(ref)</code> and
                staged into OPFS-backed <code>/models/segment/</code>.  Per-class masks overlay the
                input with a per-label hue hash.
            </p>

            <div className="row">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load model')}
                </button>
                <span className="label">{progress}</span>
            </div>

            <div className="row inline">
                <input type="file" accept="image/jpeg,image/png,image/webp" onChange={handleFile} disabled={webcamOn} />
                {!webcamOn ? (
                    <button onClick={startWebcam} disabled={!model}>🎥 Start webcam</button>
                ) : (
                    <button onClick={stopWebcam} style={{ background: '#c42b2b', color: 'white' }}>■ Stop webcam</button>
                )}
            </div>

            <div className="row inline">
                <label>Score threshold <input type="number" min="0" max="1" step="0.05" value={threshold}
                    onChange={(e) => setThreshold(e.target.value)} style={{ width: '5rem' }} /></label>
                <button onClick={runSegment} disabled={!model || status === 'running' || webcamOn}>
                    {status === 'running' ? 'Segmenting…' : 'Segment'}
                </button>
                {runMs != null && <span className="label">{segments?.length ?? 0} mask(s) · {runMs.toFixed(0)} ms</span>}
            </div>

            <video ref={videoRef} style={{ display: 'none' }} playsInline muted />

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

            {segments && segments.length > 0 && (
                <table style={{ marginTop: '1rem', borderCollapse: 'collapse' }}>
                    <thead><tr><th style={{ textAlign: 'left', paddingRight: '1rem' }}>label</th>
                        <th style={{ textAlign: 'right' }}>score</th></tr></thead>
                    <tbody>
                        {segments.map((s, i) => (
                            <tr key={i}>
                                <td>{s.label ?? '(unlabelled)'}</td>
                                <td style={{ textAlign: 'right' }}>{s.score?.toFixed(3) ?? ''}</td>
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
