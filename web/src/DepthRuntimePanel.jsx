// Monocular depth estimation panel — Depth-Anything v2 (small) through
// the Wit-components path.  Image upload → model.estimate(image) →
// depth-field rendered as inferno heatmap on the output canvas.

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { metrics, formatRun } from './runtime/metrics.js';
import { startWebcamLoop } from './webcam.js';

const REF = 'Xenova/depth-anything-small-hf';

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

// Inferno-style colormap — approximates the standard matplotlib inferno
// at a handful of control stops, lerp'd linearly.  Good contrast on
// both bright and dark depth regions.
const INFERNO = [
    [0, 0, 4],
    [40, 11, 84],
    [101, 21, 110],
    [159, 42, 99],
    [212, 72, 66],
    [245, 125, 21],
    [250, 193, 39],
    [252, 255, 164],
];
function inferno(t) {
    const n = INFERNO.length - 1;
    const x = Math.max(0, Math.min(1, t)) * n;
    const i = Math.min(n - 1, Math.floor(x));
    const f = x - i;
    const a = INFERNO[i], b = INFERNO[i + 1];
    return [
        Math.round(a[0] + (b[0] - a[0]) * f),
        Math.round(a[1] + (b[1] - a[1]) * f),
        Math.round(a[2] + (b[2] - a[2]) * f),
    ];
}

function renderDepthField(canvas, depthField) {
    const { width, height, data } = depthField;
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');
    const img = ctx.createImageData(width, height);
    // depth-estimate returns data as u8 bytes in [0, 255] for
    // the `normalized` scale.  Treat higher = closer.
    for (let i = 0; i < width * height; i++) {
        const v = data[i] / 255;
        const [r, g, b] = inferno(v);
        const j = i * 4;
        img.data[j] = r;
        img.data[j + 1] = g;
        img.data[j + 2] = b;
        img.data[j + 3] = 255;
    }
    ctx.putImageData(img, 0, 0);
}

export default function DepthRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [depthField, setDepthField] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [lastRun, setLastRun] = useState(null);
    const [webcamOn, setWebcamOn] = useState(false);
    const inputCanvasRef = useRef(null);
    const depthCanvasRef = useRef(null);
    const imageFileRef = useRef(null);
    const videoRef = useRef(null);
    const webcamSessionRef = useRef(null);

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
            console.error('depth: load failed', e);
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        imageFileRef.current = file;
        setDepthField(null); setRunMs(null); setError('');
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            await drawEncoded(inputCanvasRef.current, bytes);
        } catch (err) {
            setError(`image load failed: ${err.message ?? err}`);
        }
    }

    async function startWebcam() {
        if (!model) { setError('load the model first'); return; }
        setError('');
        webcamSessionRef.current = startWebcamLoop({
            video: videoRef.current,
            intervalMs: 300,
            format: 'jpeg',
            quality: 0.85,
            onFrame: async (bytes) => {
                const t0 = performance.now();
                const df = await model.estimate(bytes, 'jpeg', { scale: 'normalized' });
                setDepthField(df);
                setRunMs(performance.now() - t0);
                renderDepthField(depthCanvasRef.current, df);
                const video = videoRef.current;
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

    async function runEstimate() {
        if (!model) { setError('load the model first'); return; }
        const file = imageFileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setDepthField(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const df = await model.estimate(bytes, inferImageFormat(file), { scale: 'normalized' });
            setDepthField(df);
            setRunMs(performance.now() - t0);
            renderDepthField(depthCanvasRef.current, df);
            setStatus('idle');
        } catch (e) {
            console.error('depth: run failed', e);
            setError(`estimate failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Depth (Depth-Anything v2 small · WIT path)</h2>
            <p className="label">
                Monocular depth estimation through <code>depth.wit-composed.wasm</code>.  Input is center-letterboxed
                to 518×518 + ImageNet-normalized by the guest; output is a per-pixel u8 depth-field, rendered here
                with an inferno colormap (bright = closer, dark = farther).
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
                <button onClick={runEstimate} disabled={!model || status === 'running' || webcamOn}>
                    {status === 'running' ? 'Estimating…' : 'Estimate depth'}
                </button>
                {runMs != null && depthField && (
                    <span className="label">{depthField.width}×{depthField.height} · {runMs.toFixed(0)} ms</span>
                )}
            </div>

            <video ref={videoRef} style={{ display: 'none' }} playsInline muted />

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            <div className="row" style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: '1rem' }}>
                <figure>
                    <figcaption>input</figcaption>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
                </figure>
                <figure>
                    <figcaption>depth (inferno colormap)</figcaption>
                    <canvas ref={depthCanvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
                </figure>
            </div>

            {lastRun && lastRun.ref === REF && (
                <details className="row">
                    <summary className="label">time-to-first-inference breakdown</summary>
                    <pre style={{ background: '#f6f6f6', color: '#222', padding: '0.5rem', fontSize: '0.85em', overflow: 'auto' }}>{formatRun(lastRun)}</pre>
                </details>
            )}
        </div>
    );
}
