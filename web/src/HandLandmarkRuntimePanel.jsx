// Hand-landmark panel — full MediaPipe pipeline through LiteRT.
//
// Pipeline (orchestrated JS-side; the Rust cognition-hand-landmark-
// runner runs the same chain natively):
//   1. palm_detector.tflite → palm_bboxes
//   2. For each bbox: crop to RoI (2.6× expand + square-pad per
//      MediaPipe convention), resize to 224×224
//   3. hand_landmarker.tflite → 21 keypoints in normalized RoI coords
//   4. Map keypoints back to source image coords; draw dots + edges
//
// Both TFLite models are user-upload (MediaPipe distributes via
// storage.googleapis.com, not HF).  See `storage.googleapis.com/
// mediapipe-models/palm_detector/` + `hand_landmarker/`.

import React, { useEffect, useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { userUploadCache } from './runtime/user-upload-cache.js';

const palmCache = userUploadCache('hand-landmark.palm');
const landmarksCache = userUploadCache('hand-landmark.landmarks');

// MediaPipe hand-connections — 21 keypoints, drawn as line segments.
// Palm: 0 (wrist) connects to each finger base.  Each finger: 4 edges.
const HAND_CONNECTIONS = [
    // Palm
    [0, 1], [0, 5], [0, 17], [5, 9], [9, 13], [13, 17],
    // Thumb
    [1, 2], [2, 3], [3, 4],
    // Index
    [5, 6], [6, 7], [7, 8],
    // Middle
    [9, 10], [10, 11], [11, 12],
    // Ring
    [13, 14], [14, 15], [15, 16],
    // Pinky
    [17, 18], [18, 19], [19, 20],
];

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

// Expand a bbox by `scale` around its center, square-pad to the long
// edge, clamp to image bounds.  Matches MediaPipe's crop convention.
function expandBbox(bbox, imgW, imgH, scale = 2.6) {
    const cx = bbox.x + bbox.width / 2;
    const cy = bbox.y + bbox.height / 2;
    const side = Math.max(bbox.width, bbox.height) * scale;
    const x = Math.max(0, Math.round(cx - side / 2));
    const y = Math.max(0, Math.round(cy - side / 2));
    const w = Math.min(imgW - x, Math.round(side));
    const h = Math.min(imgH - y, Math.round(side));
    return { x, y, width: w, height: h };
}

async function cropAndResize(sourceCanvas, bbox, outSize = 224) {
    const canvas = new OffscreenCanvas(outSize, outSize);
    canvas.getContext('2d').drawImage(
        sourceCanvas,
        bbox.x, bbox.y, bbox.width, bbox.height,
        0, 0, outSize, outSize,
    );
    const img = canvas.getContext('2d').getImageData(0, 0, outSize, outSize);
    return { rgb: rgbaToRgb(img.data), size: outSize };
}

function drawHand(canvas, bbox, keypoints) {
    const ctx = canvas.getContext('2d');
    // Bbox outline
    ctx.strokeStyle = '#2ecc71';
    ctx.lineWidth = 2;
    ctx.strokeRect(bbox.x, bbox.y, bbox.width, bbox.height);
    // Keypoints — in source-image coords after mapping back
    const pts = keypoints.map((kp) => ({
        x: bbox.x + kp.x * bbox.width,
        y: bbox.y + kp.y * bbox.height,
    }));
    // Edges first (so dots sit on top)
    ctx.strokeStyle = '#3498db';
    ctx.lineWidth = 2;
    for (const [a, b] of HAND_CONNECTIONS) {
        if (!pts[a] || !pts[b]) continue;
        ctx.beginPath();
        ctx.moveTo(pts[a].x, pts[a].y);
        ctx.lineTo(pts[b].x, pts[b].y);
        ctx.stroke();
    }
    // Keypoint dots
    ctx.fillStyle = '#e74c3c';
    for (const p of pts) {
        ctx.beginPath();
        ctx.arc(p.x, p.y, 4, 0, Math.PI * 2);
        ctx.fill();
    }
}

export default function HandLandmarkRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [palmService, setPalmService] = useState(null);
    const [landmarksService, setLandmarksService] = useState(null);
    const [modelInfo, setModelInfo] = useState({ palm: null, landmarks: null });
    const [hands, setHands] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const canvasRef = useRef(null);
    const imageFileRef = useRef(null);

    async function _loadPalm(bytes, name) {
        try {
            const svc = await cognition.palmDetect({ modelBytes: bytes });
            setPalmService(svc);
            setModelInfo((m) => ({ ...m, palm: `${name} (${bytes.length.toLocaleString()} B)` }));
        } catch (err) {
            setError(`palm model load failed: ${err.message ?? err}`);
        }
    }
    async function _loadLandmarks(bytes, name) {
        try {
            const svc = await cognition.landmarksModel({ modelBytes: bytes });
            setLandmarksService(svc);
            setModelInfo((m) => ({ ...m, landmarks: `${name} (${bytes.length.toLocaleString()} B)` }));
        } catch (err) {
            setError(`landmarks model load failed: ${err.message ?? err}`);
        }
    }

    async function handlePalm(e) {
        const f = e.target.files?.[0]; if (!f) return;
        const bytes = new Uint8Array(await f.arrayBuffer());
        await _loadPalm(bytes, f.name);
        palmCache.put(bytes, f.name).catch(() => {});
    }
    async function handleLandmarks(e) {
        const f = e.target.files?.[0]; if (!f) return;
        const bytes = new Uint8Array(await f.arrayBuffer());
        await _loadLandmarks(bytes, f.name);
        landmarksCache.put(bytes, f.name).catch(() => {});
    }

    useEffect(() => {
        let cancelled = false;
        (async () => {
            const [palmHit, lmHit] = await Promise.all([palmCache.get(), landmarksCache.get()]);
            if (cancelled) return;
            if (palmHit) await _loadPalm(palmHit.bytes, `${palmHit.name} (cached)`);
            if (lmHit) await _loadLandmarks(lmHit.bytes, `${lmHit.name} (cached)`);
        })();
        return () => { cancelled = true; };
    }, []);

    async function handleFile(e) {
        const f = e.target.files?.[0]; if (!f) return;
        imageFileRef.current = f;
        setHands(null); setRunMs(null); setError('');
        try {
            await drawEncoded(canvasRef.current, new Uint8Array(await f.arrayBuffer()));
        } catch (err) {
            setError(`image load failed: ${err.message ?? err}`);
        }
    }

    async function runPipeline() {
        if (!palmService || !landmarksService) {
            setError('upload both TFLite models first'); return;
        }
        if (!imageFileRef.current) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setHands(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const canvas = canvasRef.current;
            const srcW = canvas.width, srcH = canvas.height;
            const img = canvas.getContext('2d').getImageData(0, 0, srcW, srcH);
            const rgb = rgbaToRgb(img.data);
            // Stage 1: palm detect.
            const palms = await palmService.detect(rgb, srcW, srcH);
            // Stage 2+3: for each palm bbox → RoI crop → landmarks.
            const detected = [];
            for (const p of palms) {
                const roi = expandBbox(
                    { x: p.bbox.x * srcW, y: p.bbox.y * srcH,
                      width: p.bbox.width * srcW, height: p.bbox.height * srcH },
                    srcW, srcH,
                );
                const { rgb: cropRgb, size } = await cropAndResize(canvas, roi);
                const keypoints = await landmarksService.landmarks(cropRgb, size, size);
                detected.push({ bbox: roi, keypoints, confidence: p.score });
            }
            setHands(detected);
            setRunMs(performance.now() - t0);
            // Redraw image + overlay hands.
            await drawEncoded(canvasRef.current, new Uint8Array(await imageFileRef.current.arrayBuffer()));
            for (const hand of detected) drawHand(canvasRef.current, hand.bbox, hand.keypoints);
            setStatus('idle');
        } catch (e) {
            console.error('hand-landmark: run failed', e);
            setError(`run failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Hand-landmark (MediaPipe · LiteRT · WIT path)</h2>
            <p className="label">
                Full MediaPipe pipeline — palm_detector → RoI crop → hand_landmarker → 21 keypoints.
                Both TFLite files are user-upload (MediaPipe only distributes via Google's CDN).
                Download from <code>storage.googleapis.com/mediapipe-models/{"{palm_detector,hand_landmarker}"}/</code>.
            </p>

            <div className="row inline">
                <label>palm_detector.tflite <input type="file" accept=".tflite" onChange={handlePalm} /></label>
                <span className="label">{modelInfo.palm ?? 'no palm model'}</span>
            </div>
            <div className="row inline">
                <label>hand_landmarker.tflite <input type="file" accept=".tflite" onChange={handleLandmarks} /></label>
                <span className="label">{modelInfo.landmarks ?? 'no landmarks model'}</span>
            </div>

            <div className="row">
                <input type="file" accept="image/png,image/jpeg,image/webp" onChange={handleFile} />
            </div>

            <div className="row inline">
                <button onClick={runPipeline} disabled={!palmService || !landmarksService || status === 'running'}>
                    {status === 'running' ? 'Running…' : 'Detect hands + landmarks'}
                </button>
                {runMs != null && <span className="label">{hands?.length ?? 0} hand(s) · {runMs.toFixed(0)} ms</span>}
            </div>

            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}

            <div className="row">
                <canvas ref={canvasRef} style={{ maxWidth: '100%', border: '1px solid #ccc' }} />
            </div>
        </div>
    );
}
