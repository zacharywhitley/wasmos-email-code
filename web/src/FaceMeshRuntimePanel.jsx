// MediaPipe FaceMesh panel — closes new-capabilities Item M1.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded, drawBoxes, drawLandmarks } from './_capability-panel-utils.js';

const REF = 'cognition://face-landmark/mediapipe';

export default function FaceMeshRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [faces, setFaces] = useState([]);
    const [maxFaces, setMaxFaces] = useState(4);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const inputCanvasRef = useRef(null);
    const overlayCanvasRef = useRef(null);
    const fileRef = useRef(null);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setFaces([]);
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending — invocation will error');
            setStatus('idle');
        } catch (e) { setError(`load failed: ${e.message ?? e}`); setStatus('error'); }
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        fileRef.current = file;
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            await drawEncoded(inputCanvasRef.current, bytes);
            const overlay = overlayCanvasRef.current;
            overlay.width = inputCanvasRef.current.width;
            overlay.height = inputCanvasRef.current.height;
            overlay.getContext('2d').clearRect(0, 0, overlay.width, overlay.height);
        } catch (err) { setError(`image load failed: ${err.message ?? err}`); }
    }

    async function runFaceMesh() {
        if (!model) { setError('load the model first'); return; }
        const file = fileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setFaces([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const r = await model.detectFaces(image, { maxFaces: Number(maxFaces) });
            setFaces(r);
            setRunMs(performance.now() - t0);
            const overlay = overlayCanvasRef.current;
            overlay.width = inputCanvasRef.current.width;
            overlay.height = inputCanvasRef.current.height;
            overlay.getContext('2d').drawImage(inputCanvasRef.current, 0, 0);
            drawBoxes(overlay, r.map((f) => ({ bbox: f.bbox, score: f.score })), { strokeColor: '#1e88e5' });
            for (const face of r) drawLandmarks(overlay, face.landmarks, { radius: 1, color: '#ff5722' });
            setStatus('idle');
        } catch (e) { setError(`face-mesh failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>MediaPipe FaceMesh (468 landmarks + irises)</h2>
            <p className="label">
                <code>tegmentum:ai/face-landmark#detect-faces</code> — BlazeFace short-range detector
                → face RoI crop → facemesh landmarker.  Shipped under new-capabilities Item M1
                (LiteRT lane; depends on M3's face detector).
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load FaceMesh')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" onChange={handleFile} />
                <label>Max faces <input type="number" min="1" max="10" value={maxFaces}
                    onChange={(e) => setMaxFaces(e.target.value)} style={{ width: '4rem' }} /></label>
                <button onClick={runFaceMesh} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Detecting…' : 'Detect face landmarks'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms · {faces.length} face(s)</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <div className="label">Input</div>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
                <div>
                    <div className="label">Mesh overlay</div>
                    <canvas ref={overlayCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
            </div>
        </div>
    );
}
