// ViT image-classification panel through the Wit-components path.
// Model: google/vit-base-patch16-224 (ImageNet-1k, 1000 classes).
// Panel handles ImageNet mean/std normalisation + CHW pack panel-side
// (the WIT exposes `classify(data: list<f32>, h, w, {top-k})`).

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { metrics, formatRun } from './runtime/metrics.js';
import { startWebcamLoop } from './webcam.js';

const REF = 'Xenova/vit-base-patch16-224';
const IMG_SIZE = 224;
const IMAGENET_MEAN = [0.485, 0.456, 0.406];
const IMAGENET_STD = [0.229, 0.224, 0.225];

function sourceToChwFloat32(source, srcW, srcH) {
    const canvas = new OffscreenCanvas(IMG_SIZE, IMG_SIZE);
    const ctx = canvas.getContext('2d');
    const minSide = Math.min(srcW, srcH);
    const sx = (srcW - minSide) / 2;
    const sy = (srcH - minSide) / 2;
    ctx.drawImage(source, sx, sy, minSide, minSide, 0, 0, IMG_SIZE, IMG_SIZE);
    const { data } = ctx.getImageData(0, 0, IMG_SIZE, IMG_SIZE);

    const out = new Float32Array(3 * IMG_SIZE * IMG_SIZE);
    const plane = IMG_SIZE * IMG_SIZE;
    for (let y = 0; y < IMG_SIZE; y++) {
        for (let x = 0; x < IMG_SIZE; x++) {
            const i = (y * IMG_SIZE + x) * 4;
            const r = data[i] / 255, g = data[i + 1] / 255, b = data[i + 2] / 255;
            const p = y * IMG_SIZE + x;
            out[p]              = (r - IMAGENET_MEAN[0]) / IMAGENET_STD[0];
            out[p + plane]      = (g - IMAGENET_MEAN[1]) / IMAGENET_STD[1];
            out[p + 2 * plane]  = (b - IMAGENET_MEAN[2]) / IMAGENET_STD[2];
        }
    }
    return out;
}

async function imageToChwFloat32(file) {
    const bitmap = await createImageBitmap(await file.arrayBuffer().then((b) => new Blob([b])));
    try {
        return sourceToChwFloat32(bitmap, bitmap.width, bitmap.height);
    } finally {
        bitmap.close();
    }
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

export default function VitClassifyRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [predictions, setPredictions] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [lastRun, setLastRun] = useState(null);
    const [topK, setTopK] = useState(5);
    const [webcamOn, setWebcamOn] = useState(false);
    const canvasRef = useRef(null);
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
            console.error('vit: load failed', e);
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        imageFileRef.current = file;
        setPredictions(null); setRunMs(null); setError('');
        try {
            await drawEncoded(canvasRef.current, new Uint8Array(await file.arrayBuffer()));
        } catch (err) {
            setError(`image load failed: ${err.message ?? err}`);
        }
    }

    async function startWebcam() {
        if (!model) { setError('load the model first'); return; }
        setError('');
        webcamSessionRef.current = startWebcamLoop({
            video: videoRef.current,
            intervalMs: 200,
            format: 'jpeg',
            quality: 0.85,
            onFrame: async (_bytes) => {
                const video = videoRef.current;
                const w = video.videoWidth, h = video.videoHeight;
                if (!w || !h) return;
                const chw = sourceToChwFloat32(video, w, h);
                const t0 = performance.now();
                const preds = await model.classify(chw, IMG_SIZE, IMG_SIZE, { topK: Number(topK) });
                setPredictions(preds);
                setRunMs(performance.now() - t0);
                const c = canvasRef.current;
                c.width = w; c.height = h;
                c.getContext('2d').drawImage(video, 0, 0);
            },
        });
        setWebcamOn(true);
    }

    function stopWebcam() {
        webcamSessionRef.current?.stop();
        webcamSessionRef.current = null;
        setWebcamOn(false);
    }

    async function runClassify() {
        if (!model) { setError('load the model first'); return; }
        const file = imageFileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setPredictions(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const chw = await imageToChwFloat32(file);
            const preds = await model.classify(chw, IMG_SIZE, IMG_SIZE, { topK: Number(topK) });
            setPredictions(preds);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            console.error('vit: run failed', e);
            setError(`classify failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Image classify (ViT-B/16 · ImageNet-1k · WIT path)</h2>
            <p className="label">
                google/vit-base-patch16-224 fine-tuned on ImageNet-1k through <code>image-classify-vit.wit-composed.wasm</code>.
                Panel does the ImageNet mean/std + CHW pack; guest reads <code>list&lt;f32&gt;</code> + height/width and
                returns top-k <code>(label-id, score)</code> pairs.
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
                <label>Top-K <input type="number" min="1" max="20" step="1" value={topK}
                    onChange={(e) => setTopK(e.target.value)} style={{ width: '4rem' }} /></label>
                <button onClick={runClassify} disabled={!model || status === 'running' || webcamOn}>
                    {status === 'running' ? 'Classifying…' : 'Classify'}
                </button>
                {runMs != null && <span className="label">{predictions?.length ?? 0} class(es) · {runMs.toFixed(0)} ms</span>}
            </div>

            <video ref={videoRef} style={{ display: 'none' }} playsInline muted />

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            <div className="row">
                <canvas ref={canvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
            </div>

            {predictions && predictions.length > 0 && (
                <table style={{ marginTop: '1rem', borderCollapse: 'collapse' }}>
                    <thead><tr>
                        <th style={{ textAlign: 'left', paddingRight: '1rem' }}>label</th>
                        <th style={{ textAlign: 'right', paddingRight: '1rem' }}>score</th>
                        <th style={{ textAlign: 'left' }}>bar</th>
                    </tr></thead>
                    <tbody>
                        {predictions.map((p, i) => (
                            <tr key={i}>
                                <td>{p.label}</td>
                                <td style={{ textAlign: 'right', paddingRight: '1rem', fontVariantNumeric: 'tabular-nums' }}>
                                    {p.score.toFixed(3)}
                                </td>
                                <td style={{ width: 240 }}>
                                    <div style={{
                                        background: `hsl(${(1 - p.score) * 100} 70% 45%)`,
                                        height: 10,
                                        width: `${Math.max(2, p.score * 100)}%`,
                                    }} />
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
