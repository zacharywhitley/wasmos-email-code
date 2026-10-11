// Object detection panel — now uses `cognition.load({ref})` across
// multiple detector families (YOLOv8n anchor-free + NMS, DETR set-
// based, etc.).  Model picker switches between presets; the lifecycle
// facade handles everything downstream.

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { metrics, formatRun } from './runtime/metrics.js';

const PRESETS = {
    'salim4n/yolov8n-detect-onnx': {
        label: 'YOLOv8n (anchor-free, NMS)',
        sizeHint: '~12 MB',
    },
    'Xenova/detr-resnet-50': {
        label: 'DETR (set-based, no NMS)',
        sizeHint: '~160 MB',
    },
    'onnx-community/rtdetr_r50vd_coco_o365': {
        label: 'RT-DETR R50vd (COCO+O365, query decoder)',
        sizeHint: '~165 MB',
    },
};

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

function drawBoxes(canvas, detections) {
    const ctx = canvas.getContext('2d');
    const W = canvas.width;
    const H = canvas.height;
    const scale = Math.max(1, W / 800);
    ctx.lineWidth = Math.max(2, 2 * scale);
    ctx.font = `${Math.round(14 * scale)}px system-ui, sans-serif`;
    ctx.textBaseline = 'top';
    for (const d of detections) {
        // Normalised [0, 1] coords from detect-component — scale to pixels.
        const bx = d.box.x * W;
        const by = d.box.y * H;
        const bw = d.box.width * W;
        const bh = d.box.height * H;
        let hue = 0;
        for (const c of d.label) hue = (hue * 31 + c.charCodeAt(0)) % 360;
        const color = `hsl(${hue} 80% 45%)`;
        ctx.strokeStyle = color;
        ctx.strokeRect(bx, by, bw, bh);
        const label = `${d.label} ${(d.confidence * 100).toFixed(0)}%`;
        const metrics = ctx.measureText(label);
        const textH = (metrics.actualBoundingBoxAscent ?? 10) + (metrics.actualBoundingBoxDescent ?? 4);
        const padX = Math.round(5 * scale);
        const padY = Math.round(3 * scale);
        const labelW = metrics.width + padX * 2;
        const labelH = textH + padY * 2;
        let labelY = by - labelH;
        if (labelY < 0) labelY = by + 2;
        ctx.fillStyle = color;
        ctx.fillRect(bx, labelY, labelW, labelH);
        ctx.fillStyle = 'white';
        ctx.fillText(label, bx + padX, labelY + padY);
    }
}

export default function DetectRuntimePanel() {
    const [refId, setRefId] = useState(Object.keys(PRESETS)[0]);
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [detections, setDetections] = useState(null);
    const [confThreshold, setConfThreshold] = useState(0.25);
    const [iouThreshold, setIouThreshold] = useState(0.7);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [lastRun, setLastRun] = useState(null);
    const [webcamOn, setWebcamOn] = useState(false);
    const inputCanvasRef = useRef(null);
    const outputCanvasRef = useRef(null);
    const imageFileRef = useRef(null);
    const videoRef = useRef(null);
    const webcamStopRef = useRef(false);
    const webcamStreamRef = useRef(null);

    useEffect(() => metrics.subscribe(() => {
        setLastRun(metrics.lastRun());
    }), []);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null);
        try {
            const m = await cognition.load({
                ref: refId,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress('ready');
            setStatus('idle');
        } catch (e) {
            console.error('detect: load failed', e);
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

    async function startWebcam() {
        if (!model) { setError('load the model first'); return; }
        setError('');
        try {
            const stream = await navigator.mediaDevices.getUserMedia({
                video: { width: { ideal: 640 }, height: { ideal: 480 } },
            });
            webcamStreamRef.current = stream;
            const video = videoRef.current;
            video.srcObject = stream;
            await video.play();
            setWebcamOn(true);
            webcamStopRef.current = false;
            // Loop: capture frame → detect → overlay → repeat.
            (async () => {
                while (!webcamStopRef.current) {
                    try {
                        const w = video.videoWidth, h = video.videoHeight;
                        const canvas = new OffscreenCanvas(w, h);
                        canvas.getContext('2d').drawImage(video, 0, 0);
                        const blob = await canvas.convertToBlob({ type: 'image/jpeg', quality: 0.85 });
                        const bytes = new Uint8Array(await blob.arrayBuffer());
                        const t0 = performance.now();
                        const dets = await model.detect(bytes, 'jpeg', {
                            confidenceThreshold: Number(confThreshold),
                            iouThreshold: Number(iouThreshold),
                        });
                        setDetections(dets);
                        setRunMs(performance.now() - t0);
                        const out = outputCanvasRef.current;
                        out.width = w; out.height = h;
                        out.getContext('2d').drawImage(video, 0, 0);
                        drawBoxes(out, dets);
                    } catch (err) {
                        console.warn('webcam frame', err);
                        break;
                    }
                    // ~5 fps cap so UI stays responsive on CPU EP.
                    await new Promise((r) => setTimeout(r, 200));
                }
            })();
        } catch (e) {
            console.error('webcam: start failed', e);
            setError(`webcam failed: ${e.message ?? e}`);
        }
    }

    function stopWebcam() {
        webcamStopRef.current = true;
        try { webcamStreamRef.current?.getTracks().forEach((t) => t.stop()); } catch { /* no-op */ }
        webcamStreamRef.current = null;
        if (videoRef.current) videoRef.current.srcObject = null;
        setWebcamOn(false);
    }

    async function runDetect() {
        if (!model) { setError('load the model first'); return; }
        const file = imageFileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setDetections(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const dets = await model.detect(bytes, inferImageFormat(file), {
                confidenceThreshold: Number(confThreshold),
                iouThreshold: Number(iouThreshold),
            });
            const ms = performance.now() - t0;
            setDetections(dets);
            setRunMs(ms);
            await drawEncoded(outputCanvasRef.current, bytes);
            drawBoxes(outputCanvasRef.current, dets);
            setStatus('idle');
        } catch (e) {
            console.error('detect: run failed', e);
            setError(`detect failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Detect (object detection · WIT path)</h2>
            <p className="label">
                Choose a detector family + load the model; the facade walks REMOTE → CACHED → MATERIALIZED → DEVICE-RESIDENT →
                WARM and returns a <code>model.detect(imageBytes, 'png', options)</code> handle.
                Both lanes export <code>tegmentum:ai/vision</code> but ride different composed artifacts and
                postprocessing heads.
            </p>

            <div className="row inline">
                <label>Model{' '}
                    <select value={refId} onChange={(e) => { setRefId(e.target.value); setModel(null); }}>
                        {Object.entries(PRESETS).map(([id, p]) => (
                            <option key={id} value={id}>{p.label} · {p.sizeHint}</option>
                        ))}
                    </select>
                </label>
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
                <label>Confidence <input type="number" min="0" max="1" step="0.05" value={confThreshold}
                    onChange={(e) => setConfThreshold(e.target.value)} style={{ width: '5rem' }} /></label>
                <label>IoU <input type="number" min="0" max="1" step="0.05" value={iouThreshold}
                    onChange={(e) => setIouThreshold(e.target.value)} style={{ width: '5rem' }} /></label>
                <button onClick={runDetect} disabled={!model || status === 'running' || webcamOn}>
                    {status === 'running' ? 'Detecting…' : 'Detect'}
                </button>
                {runMs != null && (
                    <span className="label">{detections?.length ?? 0} detection(s) · {runMs.toFixed(0)} ms</span>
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
                    <figcaption>output</figcaption>
                    <canvas ref={outputCanvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
                </figure>
            </div>

            {detections && detections.length > 0 && (() => {
                const canvas = outputCanvasRef.current;
                const W = canvas?.width ?? 1;
                const H = canvas?.height ?? 1;
                return (
                    <table style={{ marginTop: '1rem', borderCollapse: 'collapse' }}>
                        <thead><tr><th style={{ textAlign: 'left', paddingRight: '1rem' }}>label</th>
                            <th style={{ textAlign: 'right', paddingRight: '1rem' }}>conf</th>
                            <th style={{ textAlign: 'left' }}>box (x, y, w, h) px</th></tr></thead>
                        <tbody>
                            {detections.map((d, i) => (
                                <tr key={i}>
                                    <td>{d.label}</td>
                                    <td style={{ textAlign: 'right', paddingRight: '1rem' }}>{d.confidence.toFixed(3)}</td>
                                    <td>({(d.box.x * W).toFixed(0)}, {(d.box.y * H).toFixed(0)}, {(d.box.width * W).toFixed(0)}, {(d.box.height * H).toFixed(0)})</td>
                                </tr>
                            ))}
                        </tbody>
                    </table>
                );
            })()}

            {lastRun && lastRun.ref === refId && (
                <details className="row">
                    <summary className="label">time-to-first-inference breakdown</summary>
                    <pre style={{ background: '#f6f6f6', color: '#222', padding: '0.5rem', fontSize: '0.85em', overflow: 'auto' }}>{formatRun(lastRun)}</pre>
                </details>
            )}
        </div>
    );
}
