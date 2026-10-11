// SAM-2 interactive segmentation panel.  Encoder + decoder two-graph
// bundle; the panel uploads a 1024×1024-ready image, point-prompts
// via click, and the component runs the decoder once per prompt
// group to produce a mask.
//
// Model refs: public SAM-2 ONNX exports are large (~400 MB encoder
// alone) — this panel takes user-supplied encoder.onnx + decoder.onnx
// uploads so demos aren't gated on a specific HF repo.

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { userUploadCache } from './runtime/user-upload-cache.js';

const encoderCache = userUploadCache('sam2.encoder');
const decoderCache = userUploadCache('sam2.decoder');

function inferImageFormat(file) {
    const n = (file.name || '').toLowerCase();
    if (n.endsWith('.png')) return 'png';
    if (n.endsWith('.webp')) return 'webp';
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
        return { width: img.naturalWidth, height: img.naturalHeight };
    } finally {
        URL.revokeObjectURL(url);
    }
}

export default function Sam2RuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [service, setService] = useState(null);
    const [modelInfo, setModelInfo] = useState({ encoder: null, decoder: null });
    const [points, setPoints] = useState([]); // [{x, y, positive}]
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const imageCanvasRef = useRef(null);
    const outputCanvasRef = useRef(null);
    const imageFileRef = useRef(null);
    const imageDimsRef = useRef({ width: 0, height: 0 });
    const webcamVideoRef = useRef(null);

    async function tryLoad(encoderBytes, decoderBytes) {
        setError(''); setStatus('loading'); setService(null);
        try {
            const svc = await cognition.segmentSam2({ encoderBytes, decoderBytes });
            setService(svc);
            setStatus('idle');
        } catch (e) {
            console.error('sam2: load failed', e);
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    const [encBuf, setEncBuf] = useState(null);
    const [decBuf, setDecBuf] = useState(null);

    async function handleEncoder(e) {
        const f = e.target.files?.[0]; if (!f) return;
        const b = new Uint8Array(await f.arrayBuffer());
        setEncBuf(b); setModelInfo((m) => ({ ...m, encoder: `${f.name} (${b.length.toLocaleString()} B)` }));
        encoderCache.put(b, f.name).catch(() => { /* best-effort */ });
    }
    async function handleDecoder(e) {
        const f = e.target.files?.[0]; if (!f) return;
        const b = new Uint8Array(await f.arrayBuffer());
        setDecBuf(b); setModelInfo((m) => ({ ...m, decoder: `${f.name} (${b.length.toLocaleString()} B)` }));
        decoderCache.put(b, f.name).catch(() => { /* best-effort */ });
    }

    // Rehydrate cached uploads so returning users see the panel ready.
    useEffect(() => {
        let cancelled = false;
        (async () => {
            const [encHit, decHit] = await Promise.all([encoderCache.get(), decoderCache.get()]);
            if (cancelled) return;
            if (encHit) {
                setEncBuf(encHit.bytes);
                setModelInfo((m) => ({ ...m, encoder: `${encHit.name} (${encHit.bytes.length.toLocaleString()} B, cached)` }));
            }
            if (decHit) {
                setDecBuf(decHit.bytes);
                setModelInfo((m) => ({ ...m, decoder: `${decHit.name} (${decHit.bytes.length.toLocaleString()} B, cached)` }));
            }
            if (encHit && decHit) {
                tryLoad(encHit.bytes, decHit.bytes);
            }
        })();
        return () => { cancelled = true; };
    }, []);

    async function forgetCached() {
        await Promise.all([encoderCache.clear(), decoderCache.clear()]);
        setEncBuf(null); setDecBuf(null); setService(null);
        setModelInfo({ encoder: null, decoder: null });
    }

    async function loadRegistered() {
        setError(''); setStatus('loading'); setService(null);
        try {
            const svc = await cognition.load({
                ref: 'diffusionstudio/sam2.1-tiny-video-onnx-fp16',
                onProgress: (p) => setModelInfo((m) => ({
                    ...m,
                    encoder: `${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`,
                })),
            });
            setService(svc);
            setModelInfo({
                encoder: 'SAM-2.1 tiny vision_encoder (auto-fetched)',
                decoder: 'SAM-2.1 tiny mask_decoder (auto-fetched)',
            });
            setStatus('idle');
        } catch (e) {
            console.error('sam2: auto-fetch load failed', e);
            setError(`auto-fetch failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function snapFromWebcam() {
        setError('');
        try {
            const stream = await navigator.mediaDevices.getUserMedia({
                video: { width: { ideal: 1024 }, height: { ideal: 1024 } },
            });
            const video = webcamVideoRef.current;
            video.srcObject = stream;
            await video.play();
            // Wait a tick for video dims to settle.
            await new Promise((r) => setTimeout(r, 150));
            const w = video.videoWidth || 640;
            const h = video.videoHeight || 480;
            const canvas = new OffscreenCanvas(w, h);
            canvas.getContext('2d').drawImage(video, 0, 0);
            stream.getTracks().forEach((t) => t.stop());
            video.srcObject = null;
            const blob = await canvas.convertToBlob({ type: 'image/jpeg', quality: 0.92 });
            const bytes = new Uint8Array(await blob.arrayBuffer());
            const file = new File([blob], `webcam-${Date.now()}.jpg`, { type: 'image/jpeg' });
            imageFileRef.current = file;
            setPoints([]);
            const dims = await drawEncoded(imageCanvasRef.current, bytes);
            imageDimsRef.current = dims;
            await drawEncoded(outputCanvasRef.current, bytes);
        } catch (err) {
            console.error('sam2: webcam snap failed', err);
            setError(`webcam snap failed: ${err.message ?? err}`);
        }
    }

    async function handleImage(e) {
        const f = e.target.files?.[0]; if (!f) return;
        imageFileRef.current = f;
        setPoints([]);
        try {
            const bytes = new Uint8Array(await f.arrayBuffer());
            const dims = await drawEncoded(imageCanvasRef.current, bytes);
            imageDimsRef.current = dims;
            // Mirror input into output canvas as a starting point.
            await drawEncoded(outputCanvasRef.current, bytes);
        } catch (err) {
            setError(`image load failed: ${err.message ?? err}`);
        }
    }

    function handleCanvasClick(e, positive) {
        if (!imageDimsRef.current.width) return;
        const canvas = imageCanvasRef.current;
        const rect = canvas.getBoundingClientRect();
        const scaleX = canvas.width / rect.width;
        const scaleY = canvas.height / rect.height;
        const x = (e.clientX - rect.left) * scaleX;
        const y = (e.clientY - rect.top) * scaleY;
        setPoints((prev) => [...prev, { x, y, positive }]);
        // Draw a visible marker.
        const ctx = canvas.getContext('2d');
        ctx.beginPath();
        ctx.fillStyle = positive ? 'lime' : 'red';
        ctx.strokeStyle = 'black';
        ctx.lineWidth = 2;
        ctx.arc(x, y, 8, 0, Math.PI * 2);
        ctx.fill();
        ctx.stroke();
    }

    async function runSegment() {
        if (!service) { setError('load encoder.onnx + decoder.onnx first'); return; }
        const f = imageFileRef.current;
        if (!f) { setError('choose an image'); return; }
        if (points.length === 0) { setError('click at least one point on the image'); return; }
        setStatus('running'); setError(''); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await f.arrayBuffer());
            const results = await service.segment(bytes, inferImageFormat(f), {
                prompts: points.map((p) => ({
                    tag: 'point',
                    val: { x: p.x, y: p.y, positive: p.positive },
                })),
                maskFormat: 'bitmap',
                scoreThreshold: 0.0,
            });
            setRunMs(performance.now() - t0);
            // Render masks over the original image on the output canvas.
            await drawEncoded(outputCanvasRef.current, bytes);
            const ctx = outputCanvasRef.current.getContext('2d');
            const W = outputCanvasRef.current.width;
            const H = outputCanvasRef.current.height;
            for (const r of results) {
                const bits = (r.mask?.tag === 'bitmap') ? r.mask.val : null;
                if (!bits) continue;
                const img = ctx.createImageData(W, H);
                for (let y = 0; y < H; y++) {
                    const sy = Math.min(bits.height - 1, Math.floor(y * bits.height / H));
                    for (let x = 0; x < W; x++) {
                        const sx = Math.min(bits.width - 1, Math.floor(x * bits.width / W));
                        if (bits.data[sy * bits.width + sx]) {
                            const i = (y * W + x) * 4;
                            img.data[i] = 60; img.data[i + 1] = 200; img.data[i + 2] = 160; img.data[i + 3] = 110;
                        }
                    }
                }
                const off = new OffscreenCanvas(W, H);
                off.getContext('2d').putImageData(img, 0, 0);
                ctx.drawImage(off, 0, 0);
            }
            // Overlay the prompt points for context.
            for (const p of points) {
                ctx.beginPath();
                ctx.fillStyle = p.positive ? 'lime' : 'red';
                ctx.strokeStyle = 'black';
                ctx.lineWidth = 2;
                ctx.arc(p.x, p.y, 8, 0, Math.PI * 2);
                ctx.fill();
                ctx.stroke();
            }
            setStatus('idle');
        } catch (e) {
            console.error('sam2: run failed', e);
            setError(`segment failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    const canLoad = encBuf && decBuf && !service;
    return (
        <div className="panel">
            <h2>Segment SAM-2 (prompt-based · WIT path)</h2>
            <p className="label">
                Prompt-driven segmentation.  Click the image to drop <strong style={{ color: 'green' }}>positive</strong>
                (left-click) or <strong style={{ color: 'red' }}>negative</strong> (shift+click) point prompts, then run.
                SAM-2 encoder+decoder weights are user-supplied (ONNX exports from
                <code> onnx-community/sam2.1-hiera-small</code> or similar) — public SAM-2 refs are gated or large,
                so no auto-fetch registered.
            </p>

            <div className="row inline">
                <button onClick={loadRegistered} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : 'Load SAM-2.1 tiny (auto-fetch)'}
                </button>
                <span className="label">or upload custom encoder+decoder:</span>
            </div>

            <div className="row inline">
                <label>encoder.onnx <input type="file" accept=".onnx" onChange={handleEncoder} /></label>{' '}
                <label>decoder.onnx <input type="file" accept=".onnx" onChange={handleDecoder} /></label>{' '}
                <button onClick={() => tryLoad(encBuf, decBuf)} disabled={!canLoad || status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (service ? 'Loaded' : 'Load')}
                </button>
                {(encBuf || decBuf) && <button onClick={forgetCached} title="Clear the OPFS-cached uploads">Forget cached</button>}
            </div>
            <div className="row label">
                encoder: {modelInfo.encoder ?? '—'} · decoder: {modelInfo.decoder ?? '—'}
            </div>

            <div className="row inline">
                <input type="file" accept="image/jpeg,image/png,image/webp" onChange={handleImage} />
                <button onClick={snapFromWebcam} disabled={!service}>📸 Snap from webcam</button>
            </div>

            <video ref={webcamVideoRef} style={{ display: 'none' }} playsInline muted />

            <div className="row inline">
                <button onClick={runSegment} disabled={!service || status === 'running' || points.length === 0}>
                    {status === 'running' ? 'Segmenting…' : `Segment (${points.length} prompt(s))`}
                </button>
                <button onClick={() => { setPoints([]); if (imageFileRef.current) handleImage({ target: { files: [imageFileRef.current] } }); }}>
                    Clear prompts
                </button>
                {runMs != null && <span className="label">{runMs.toFixed(0)} ms</span>}
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            <div className="row" style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: '1rem' }}>
                <figure>
                    <figcaption>input (left-click = positive · shift+click = negative)</figcaption>
                    <canvas ref={imageCanvasRef}
                        onClick={(e) => handleCanvasClick(e, !e.shiftKey)}
                        style={{ maxWidth: '100%', border: '1px solid #ccc', cursor: 'crosshair' }} />
                </figure>
                <figure>
                    <figcaption>mask</figcaption>
                    <canvas ref={outputCanvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
                </figure>
            </div>
        </div>
    );
}
