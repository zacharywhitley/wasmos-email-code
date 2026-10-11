// ByteTrack tracker panel.  Session-based: open with a detector model,
// then push frames one at a time.  Each push returns tracked objects
// with persistent IDs across frames (ByteTrack = IoU + Kalman match).
//
// Frames arrive from either:
//   (a) a user-selected video — the panel steps through frames via
//       <video> + requestVideoFrameCallback, pushing each decoded
//       frame as PNG bytes, OR
//   (b) individual uploaded images (for diagnostic testing).

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { startWebcamLoop } from './webcam.js';
import { userUploadCache } from './runtime/user-upload-cache.js';

const uploadCache = userUploadCache('track.yolov8n');

async function pngFromVideo(video) {
    const canvas = new OffscreenCanvas(video.videoWidth, video.videoHeight);
    canvas.getContext('2d').drawImage(video, 0, 0);
    const blob = await canvas.convertToBlob({ type: 'image/png' });
    return new Uint8Array(await blob.arrayBuffer());
}

function hueFor(id) {
    let h = 0;
    for (const c of String(id)) h = (h * 31 + c.charCodeAt(0)) % 360;
    return h;
}

function drawTracks(canvas, tracks) {
    const ctx = canvas.getContext('2d');
    const W = canvas.width, H = canvas.height;
    ctx.lineWidth = 3;
    ctx.font = '14px system-ui, sans-serif';
    ctx.textBaseline = 'top';
    for (const t of tracks) {
        const h = hueFor(t.id);
        const color = `hsl(${h} 85% 50%)`;
        const bx = t.box.x * W;
        const by = t.box.y * H;
        const bw = t.box.width * W;
        const bh = t.box.height * H;
        ctx.strokeStyle = color;
        ctx.strokeRect(bx, by, bw, bh);
        const txt = `#${t.id} ${t.label} ${(t.confidence * 100).toFixed(0)}%`;
        const m = ctx.measureText(txt);
        ctx.fillStyle = color;
        ctx.fillRect(bx, by - 20, m.width + 10, 20);
        ctx.fillStyle = 'white';
        ctx.fillText(txt, bx + 5, by - 18);
    }
}

export default function TrackRuntimePanel() {
    const [modelFile, setModelFile] = useState(null);
    const [service, setService] = useState(null);
    const [status, setStatus] = useState('idle');
    const [frameCount, setFrameCount] = useState(0);
    const [lastTracks, setLastTracks] = useState([]);
    const [error, setError] = useState('');
    const [webcamOn, setWebcamOn] = useState(false);
    const canvasRef = useRef(null);
    const videoRef = useRef(null);
    const webcamVideoRef = useRef(null);
    const webcamSessionRef = useRef(null);
    const stopRef = useRef(false);

    async function _loadBytes(bytes, name) {
        setError(''); setStatus('loading'); setService(null);
        try {
            const svc = await cognition.track({ modelBytes: bytes, modelName: 'yolov8n' });
            setService(svc);
            setModelFile(`${name} (${bytes.length.toLocaleString()} B)`);
            setStatus('idle');
        } catch (err) {
            console.error('track: load failed', err);
            setError(`load failed: ${err.message ?? err}`);
            setStatus('error');
        }
    }

    async function loadRegistered() {
        setError(''); setStatus('loading'); setService(null);
        try {
            const svc = await cognition.load({
                ref: 'cognition://track/yolov8n',
                onProgress: (p) => setModelFile(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setService(svc);
            setModelFile('YOLOv8n (auto-fetched)');
            setStatus('idle');
        } catch (err) {
            console.error('track: ref load failed', err);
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

    async function forgetCached() {
        await uploadCache.clear();
        setModelFile(null);
        setService(null);
    }

    async function handleVideo(e) {
        const f = e.target.files?.[0]; if (!f) return;
        const url = URL.createObjectURL(f);
        if (videoRef.current) videoRef.current.src = url;
    }

    async function startTracking() {
        if (!service) { setError('load a detector model first'); return; }
        const video = videoRef.current;
        if (!video || !video.src) { setError('choose a video first'); return; }
        setError(''); setStatus('running'); setFrameCount(0);
        stopRef.current = false;
        try {
            await service.reset();
            video.currentTime = 0;
            await video.play();
            // Walk through frames; cap total frames + interval for the demo.
            const MAX_FRAMES = 60;
            const INTERVAL_MS = 100;
            let fc = 0;
            while (!stopRef.current && !video.ended && fc < MAX_FRAMES) {
                const pngBytes = await pngFromVideo(video);
                const tracks = await service.push(pngBytes, 'png', {
                    confidenceThreshold: 0.4,
                    matchIouThreshold: 0.3,
                });
                setLastTracks(tracks);
                setFrameCount(++fc);
                // Render overlay on the canvas.
                const canvas = canvasRef.current;
                canvas.width = video.videoWidth; canvas.height = video.videoHeight;
                canvas.getContext('2d').drawImage(video, 0, 0);
                drawTracks(canvas, tracks);
                await new Promise((r) => setTimeout(r, INTERVAL_MS));
            }
            video.pause();
            setStatus('idle');
        } catch (e) {
            console.error('track: run failed', e);
            setError(`track failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    function stopTracking() { stopRef.current = true; }

    async function startWebcam() {
        if (!service) { setError('load a detector model first'); return; }
        setError('');
        try {
            await service.reset();
            setFrameCount(0);
        } catch (err) {
            setError(`reset failed: ${err.message ?? err}`);
            return;
        }
        let fc = 0;
        webcamSessionRef.current = startWebcamLoop({
            video: webcamVideoRef.current,
            intervalMs: 150,
            format: 'jpeg',
            quality: 0.85,
            onFrame: async (bytes) => {
                const tracks = await service.push(bytes, 'jpeg', {
                    confidenceThreshold: 0.4,
                    matchIouThreshold: 0.3,
                });
                setLastTracks(tracks);
                setFrameCount(++fc);
                const webcamVid = webcamVideoRef.current;
                const canvas = canvasRef.current;
                canvas.width = webcamVid.videoWidth; canvas.height = webcamVid.videoHeight;
                canvas.getContext('2d').drawImage(webcamVid, 0, 0);
                drawTracks(canvas, tracks);
            },
        });
        setWebcamOn(true);
    }

    function stopWebcam() {
        webcamSessionRef.current?.stop();
        webcamSessionRef.current = null;
        setWebcamOn(false);
    }

    return (
        <div className="panel">
            <h2>Track (ByteTrack · WIT path)</h2>
            <p className="label">
                ByteTrack tracker — IoU-matched detections with Kalman smoothing produce persistent track IDs
                across frames.  Pick a YOLOv8n <code>.onnx</code> + a short clip; the panel walks ~60 frames
                at ~100 ms each and overlays colored boxes with sticky IDs.
            </p>

            <div className="row inline">
                <button onClick={loadRegistered} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : 'Load YOLOv8n (auto-fetch)'}
                </button>
                <label>or upload <input type="file" accept=".onnx" onChange={handleModel} /></label>
                <span className="label">{status === 'loading' ? '' : (modelFile ?? 'no model')}</span>
                {service && <button onClick={forgetCached} title="Clear the OPFS-cached upload">Forget cached</button>}
            </div>

            <div className="row">
                <label>video <input type="file" accept="video/*" onChange={handleVideo} /></label>
            </div>

            <div className="row">
                <video ref={videoRef} controls style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
            </div>

            <div className="row inline">
                <button onClick={startTracking} disabled={!service || status === 'running' || webcamOn}>
                    {status === 'running' ? 'Tracking…' : 'Start tracking'}
                </button>
                <button onClick={stopTracking} disabled={status !== 'running'}>Stop</button>
                {!webcamOn ? (
                    <button onClick={startWebcam} disabled={!service || status === 'running'}>🎥 Track webcam</button>
                ) : (
                    <button onClick={stopWebcam} style={{ background: '#c42b2b', color: 'white' }}>■ Stop webcam</button>
                )}
                <span className="label">frames: {frameCount} · last tracks: {lastTracks.length}</span>
            </div>

            <video ref={webcamVideoRef} style={{ display: 'none' }} playsInline muted />

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            <div className="row">
                <figure>
                    <figcaption>tracked frame</figcaption>
                    <canvas ref={canvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
                </figure>
            </div>

            {lastTracks.length > 0 && (
                <table style={{ marginTop: '1rem', borderCollapse: 'collapse' }}>
                    <thead><tr>
                        <th style={{ textAlign: 'left', paddingRight: '1rem' }}>id</th>
                        <th style={{ textAlign: 'left', paddingRight: '1rem' }}>label</th>
                        <th style={{ textAlign: 'right' }}>conf</th>
                    </tr></thead>
                    <tbody>
                        {lastTracks.map((t) => (
                            <tr key={t.id}>
                                <td style={{ color: `hsl(${hueFor(t.id)} 85% 45%)`, fontWeight: 600 }}>#{t.id}</td>
                                <td>{t.label}</td>
                                <td style={{ textAlign: 'right' }}>{t.confidence.toFixed(3)}</td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            )}
        </div>
    );
}
