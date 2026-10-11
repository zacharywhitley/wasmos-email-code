// Palm-detect panel — MediaPipe palm detector TFLite through the full
// WIT path: palm-detect-component (wasi:nn consumer) → wasi-nn-litert-
// component bridge → host:litert-runtime (browser-side @litertjs/core).
//
// Takes a user-uploaded TFLite palm detector (MediaPipe distributes
// via storage.googleapis.com, not HF, so there's no auto-fetch yet)
// plus an image; renders detected palms as bounding boxes.

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { userUploadCache } from './runtime/user-upload-cache.js';

const uploadCache = userUploadCache('palm-detect.tflite');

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

function rgbaToRgb(rgba) {
    const n = rgba.length / 4;
    const rgb = new Uint8Array(n * 3);
    for (let i = 0; i < n; i++) {
        rgb[i * 3] = rgba[i * 4];
        rgb[i * 3 + 1] = rgba[i * 4 + 1];
        rgb[i * 3 + 2] = rgba[i * 4 + 2];
    }
    return rgb;
}

function drawBoxes(canvas, detections) {
    const ctx = canvas.getContext('2d');
    const W = canvas.width;
    const H = canvas.height;
    ctx.lineWidth = Math.max(2, 2 * (W / 800));
    ctx.font = `${Math.round(14 * Math.max(1, W / 800))}px system-ui, sans-serif`;
    for (const d of detections) {
        const b = d.bbox;
        ctx.strokeStyle = '#2ecc71';
        ctx.strokeRect(b.x, b.y, b.width, b.height);
        const label = `${d.label || 'palm'} ${(d.score * 100).toFixed(0)}%`;
        ctx.fillStyle = 'rgba(46,204,113,0.9)';
        ctx.fillRect(b.x, b.y - 20, ctx.measureText(label).width + 10, 20);
        ctx.fillStyle = 'black';
        ctx.fillText(label, b.x + 5, b.y - 4);
    }
}

export default function PalmDetectRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [service, setService] = useState(null);
    const [modelName, setModelName] = useState(null);
    const [detections, setDetections] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const canvasRef = useRef(null);
    const imageFileRef = useRef(null);

    async function _loadBytes(bytes, name) {
        setError(''); setStatus('loading'); setService(null);
        try {
            const svc = await cognition.palmDetect({ modelBytes: bytes });
            setService(svc);
            setModelName(`${name} (${bytes.length.toLocaleString()} B)`);
            setStatus('idle');
        } catch (err) {
            console.error('palm-detect: load failed', err);
            setError(`load failed: ${err.message ?? err}`);
            setStatus('error');
        }
    }

    async function handleModel(e) {
        const f = e.target.files?.[0]; if (!f) return;
        const bytes = new Uint8Array(await f.arrayBuffer());
        await _loadBytes(bytes, f.name);
        uploadCache.put(bytes, f.name).catch(() => { /* best-effort */ });
    }

    useEffect(() => {
        let cancelled = false;
        (async () => {
            const hit = await uploadCache.get();
            if (!hit || cancelled) return;
            await _loadBytes(hit.bytes, `${hit.name} (cached)`);
        })();
        return () => { cancelled = true; };
    }, []);

    async function handleFile(e) {
        const f = e.target.files?.[0]; if (!f) return;
        imageFileRef.current = f;
        setDetections(null); setRunMs(null); setError('');
        try {
            await drawEncoded(canvasRef.current, new Uint8Array(await f.arrayBuffer()));
        } catch (err) {
            setError(`image load failed: ${err.message ?? err}`);
        }
    }

    async function runDetect() {
        if (!service) { setError('upload a TFLite palm detector first'); return; }
        if (!imageFileRef.current) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setDetections(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const canvas = canvasRef.current;
            const img = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height);
            const rgb = rgbaToRgb(img.data);
            const dets = await service.detect(rgb, canvas.width, canvas.height);
            setDetections(dets);
            setRunMs(performance.now() - t0);
            // Redraw image + overlay boxes.
            await drawEncoded(canvasRef.current, new Uint8Array(await imageFileRef.current.arrayBuffer()));
            drawBoxes(canvasRef.current, dets);
            setStatus('idle');
        } catch (e) {
            console.error('palm-detect: run failed', e);
            setError(`detect failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function forgetCached() {
        await uploadCache.clear();
        setService(null); setModelName(null);
    }

    return (
        <div className="panel">
            <h2>Palm detect (MediaPipe TFLite · WIT path)</h2>
            <p className="label">
                MediaPipe palm detector through <code>palm-detect-litert.wit-composed.wasm</code>:
                palm-detect-component (wasi:nn consumer) → wasi-nn-litert-component (bridge) →
                host:litert-runtime (browser via <code>@litertjs/core</code>).
                MediaPipe only distributes TFLites via Google's CDN, not HF — upload <code>palm_detector.tflite</code>
                from <code>storage.googleapis.com/mediapipe-models/palm_detector/</code>.
            </p>

            <div className="row inline">
                <label>palm_detector.tflite <input type="file" accept=".tflite" onChange={handleModel} /></label>
                <span className="label">{status === 'loading' ? 'loading…' : (modelName ?? 'no model')}</span>
                {service && <button onClick={forgetCached}>Forget cached</button>}
            </div>

            <div className="row">
                <input type="file" accept="image/png,image/jpeg,image/webp" onChange={handleFile} />
            </div>

            <div className="row inline">
                <button onClick={runDetect} disabled={!service || status === 'running'}>
                    {status === 'running' ? 'Detecting…' : 'Detect palms'}
                </button>
                {runMs != null && <span className="label">{detections?.length ?? 0} palm(s) · {runMs.toFixed(0)} ms</span>}
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            <div className="row">
                <canvas ref={canvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
            </div>
        </div>
    );
}
