// Optical flow panel — RAFT through the Wit-components path.
// Two image inputs (frame-a + frame-b) → dense (dx,dy) field,
// rendered as HSV: hue = angle, value = magnitude.

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { startWebcamLoop } from './webcam.js';
import { userUploadCache } from './runtime/user-upload-cache.js';

const uploadCache = userUploadCache('flow.raft');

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
            const el = new Image(); el.onload = () => res(el); el.onerror = rej; el.src = url;
        });
        canvas.width = img.naturalWidth; canvas.height = img.naturalHeight;
        canvas.getContext('2d').drawImage(img, 0, 0);
    } finally {
        URL.revokeObjectURL(url);
    }
}

function hsvToRgb(h, s, v) {
    const c = v * s;
    const hh = (h / 60) % 6;
    const x = c * (1 - Math.abs(hh % 2 - 1));
    let r = 0, g = 0, b = 0;
    if (hh < 1) { r = c; g = x; }
    else if (hh < 2) { r = x; g = c; }
    else if (hh < 3) { g = c; b = x; }
    else if (hh < 4) { g = x; b = c; }
    else if (hh < 5) { r = x; b = c; }
    else { r = c; b = x; }
    const m = v - c;
    return [Math.round((r + m) * 255), Math.round((g + m) * 255), Math.round((b + m) * 255)];
}

function renderFlowField(canvas, flowField) {
    const { width, height, data } = flowField;
    // data is packed f32 pairs (dx, dy) per pixel, little-endian.
    const dv = new DataView(new Uint8Array(data).buffer);
    const n = width * height;
    // Find max magnitude for normalisation.
    let maxMag = 0;
    const mag = new Float32Array(n);
    const ang = new Float32Array(n);
    for (let i = 0; i < n; i++) {
        const dx = dv.getFloat32(i * 8, true);
        const dy = dv.getFloat32(i * 8 + 4, true);
        const m = Math.hypot(dx, dy);
        if (m > maxMag) maxMag = m;
        mag[i] = m;
        ang[i] = Math.atan2(dy, dx);
    }
    canvas.width = width; canvas.height = height;
    const ctx = canvas.getContext('2d');
    const img = ctx.createImageData(width, height);
    const invMax = maxMag > 0 ? 1 / maxMag : 0;
    for (let i = 0; i < n; i++) {
        const hue = ((ang[i] * 180 / Math.PI) + 360) % 360;
        const v = Math.min(1, mag[i] * invMax * 2); // boost small motion
        const [r, g, b] = hsvToRgb(hue, 0.95, v);
        const j = i * 4;
        img.data[j] = r; img.data[j + 1] = g; img.data[j + 2] = b; img.data[j + 3] = 255;
    }
    ctx.putImageData(img, 0, 0);
    return maxMag;
}

export default function FlowRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [modelFile, setModelFile] = useState(null);
    const [service, setService] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [maxMag, setMaxMag] = useState(null);
    const [error, setError] = useState('');
    const [webcamOn, setWebcamOn] = useState(false);
    const aRef = useRef(null);
    const bRef = useRef(null);
    const flowRef = useRef(null);
    const fileARef = useRef(null);
    const fileBRef = useRef(null);
    const videoRef = useRef(null);
    const webcamSessionRef = useRef(null);
    const prevFrameRef = useRef(null);

    async function _loadBytes(bytes, name) {
        setError(''); setStatus('loading'); setService(null);
        try {
            const svc = await cognition.flow({ modelBytes: bytes });
            setService(svc);
            setModelFile(`${name} (${bytes.length.toLocaleString()} B)`);
            setStatus('idle');
        } catch (err) {
            console.error('flow: load failed', err);
            setError(`load failed: ${err.message ?? err}`);
            setStatus('error');
        }
    }

    async function handleModel(e) {
        const f = e.target.files?.[0];
        if (!f) return;
        const bytes = new Uint8Array(await f.arrayBuffer());
        await _loadBytes(bytes, f.name);
        uploadCache.put(bytes, f.name).catch(() => { /* best-effort */ });
    }

    async function loadRegistered() {
        setError(''); setStatus('loading'); setService(null);
        try {
            const svc = await cognition.load({
                ref: 'cognition://flow/raft',
                onProgress: (p) => setModelFile(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setService(svc);
            setModelFile('RAFT (OpenCV quantized · auto-fetched)');
            setStatus('idle');
        } catch (err) {
            console.error('flow: ref load failed', err);
            setError(`load failed: ${err.message ?? err}`);
            setStatus('error');
        }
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

    async function forgetCached() {
        await uploadCache.clear();
        setModelFile(null);
        setService(null);
    }

    async function handleFrame(which, e) {
        const f = e.target.files?.[0];
        if (!f) return;
        (which === 'a' ? fileARef : fileBRef).current = f;
        try {
            const bytes = new Uint8Array(await f.arrayBuffer());
            await drawEncoded(which === 'a' ? aRef.current : bRef.current, bytes);
        } catch (err) {
            setError(`frame-${which} load failed: ${err.message ?? err}`);
        }
    }

    async function startWebcam() {
        if (!service) { setError('load a RAFT model first'); return; }
        setError('');
        prevFrameRef.current = null;
        webcamSessionRef.current = startWebcamLoop({
            video: videoRef.current,
            intervalMs: 400,
            format: 'jpeg',
            quality: 0.85,
            onFrame: async (bytes) => {
                const prev = prevFrameRef.current;
                prevFrameRef.current = bytes;
                const video = videoRef.current;
                const bCanvas = bRef.current;
                bCanvas.width = video.videoWidth; bCanvas.height = video.videoHeight;
                bCanvas.getContext('2d').drawImage(video, 0, 0);
                if (!prev) return; // need two frames before we can run
                // Promote the previous "current" (now the A frame) onto the aRef canvas.
                await drawEncoded(aRef.current, prev);
                const t0 = performance.now();
                const field = await service.estimate(prev, 'jpeg', bytes, 'jpeg');
                setRunMs(performance.now() - t0);
                const mm = renderFlowField(flowRef.current, field);
                setMaxMag(mm);
            },
        });
        setWebcamOn(true);
    }

    function stopWebcam() {
        webcamSessionRef.current?.stop();
        webcamSessionRef.current = null;
        prevFrameRef.current = null;
        setWebcamOn(false);
    }

    async function runEstimate() {
        if (!service) { setError('load a RAFT model (.onnx) first'); return; }
        if (!fileARef.current || !fileBRef.current) { setError('choose both frames first'); return; }
        setStatus('running'); setError(''); setRunMs(null); setMaxMag(null);
        const t0 = performance.now();
        try {
            const a = new Uint8Array(await fileARef.current.arrayBuffer());
            const b = new Uint8Array(await fileBRef.current.arrayBuffer());
            const field = await service.estimate(
                a, inferImageFormat(fileARef.current),
                b, inferImageFormat(fileBRef.current),
            );
            setRunMs(performance.now() - t0);
            const mm = renderFlowField(flowRef.current, field);
            setMaxMag(mm);
            setStatus('idle');
        } catch (e) {
            console.error('flow: run failed', e);
            setError(`estimate failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Optical flow (RAFT · WIT path)</h2>
            <p className="label">
                Dense per-pixel optical flow via RAFT.  Pick a <code>.onnx</code> RAFT export + two frames; the
                flow field (f32 dx,dy pairs) is rendered as HSV — <strong>hue = direction</strong>,
                <strong> value = magnitude</strong>.  No HF ref registered because public RAFT ONNX exports vary
                in shape; upload one that matches the component's expected stride (typically 8).
            </p>

            <div className="row inline">
                <button onClick={loadRegistered} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : 'Load RAFT (auto-fetch)'}
                </button>
                <label>or upload <input type="file" accept=".onnx" onChange={handleModel} /></label>
                <span className="label">{modelFile ?? 'no model'}</span>
                {service && <button onClick={forgetCached} title="Clear the OPFS-cached upload">Forget cached</button>}
            </div>

            <div className="row inline">
                <label>frame A <input type="file" accept="image/*" onChange={(e) => handleFrame('a', e)} disabled={webcamOn} /></label>{' '}
                <label>frame B <input type="file" accept="image/*" onChange={(e) => handleFrame('b', e)} disabled={webcamOn} /></label>
                {!webcamOn ? (
                    <button onClick={startWebcam} disabled={!service}>🎥 Start webcam</button>
                ) : (
                    <button onClick={stopWebcam} style={{ background: '#c42b2b', color: 'white' }}>■ Stop webcam</button>
                )}
            </div>

            <div className="row inline">
                <button onClick={runEstimate} disabled={!service || status === 'running' || webcamOn}>
                    {status === 'running' ? 'Estimating…' : 'Estimate flow'}
                </button>
                {runMs != null && (
                    <span className="label">{runMs.toFixed(0)} ms · max |flow| = {maxMag?.toFixed(2)} px</span>
                )}
            </div>

            <video ref={videoRef} style={{ display: 'none' }} playsInline muted />

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            <div className="row" style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: '1rem' }}>
                <figure><figcaption>frame A</figcaption><canvas ref={aRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} /></figure>
                <figure><figcaption>frame B</figcaption><canvas ref={bRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} /></figure>
            </div>
            <div className="row">
                <figure><figcaption>flow (HSV: hue=direction, value=magnitude)</figcaption><canvas ref={flowRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} /></figure>
            </div>
        </div>
    );
}
