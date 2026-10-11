// MoveNet / BlazePose panel — closes new-capabilities Item M2.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded, drawLandmarks, drawSkeleton, COCO_SKELETON } from './_capability-panel-utils.js';

const REF = 'cognition://pose-landmark/movenet';

export default function PoseLandmarkRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [poses, setPoses] = useState([]);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const inputCanvasRef = useRef(null);
    const overlayCanvasRef = useRef(null);
    const fileRef = useRef(null);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setPoses([]);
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

    async function runPose() {
        if (!model) { setError('load the model first'); return; }
        const file = fileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setPoses([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const r = await model.detectPoses(image, {});
            setPoses(r);
            setRunMs(performance.now() - t0);
            const overlay = overlayCanvasRef.current;
            overlay.width = inputCanvasRef.current.width;
            overlay.height = inputCanvasRef.current.height;
            overlay.getContext('2d').drawImage(inputCanvasRef.current, 0, 0);
            for (const pose of r) {
                drawSkeleton(overlay, pose.keypoints, COCO_SKELETON, { strokeStyle: '#2962ff', lineWidth: 3 });
                drawLandmarks(overlay, pose.keypoints, { radius: 4, color: '#ff5722' });
            }
            setStatus('idle');
        } catch (e) { setError(`pose failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Pose landmarks (MoveNet single-pose lightning)</h2>
            <p className="label">
                <code>tegmentum:ai/pose-landmark#detect-poses</code> — single-shot 17-keypoint
                COCO skeleton via LiteRT.  Shipped under new-capabilities Item M2.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load MoveNet')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" onChange={handleFile} />
                <button onClick={runPose} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Detecting…' : 'Detect pose'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms · {poses.length} pose(s)</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <div className="label">Input</div>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
                <div>
                    <div className="label">Skeleton overlay</div>
                    <canvas ref={overlayCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
            </div>
        </div>
    );
}
