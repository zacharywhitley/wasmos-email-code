// Zero-shot object detection panel — closes third-batch Item T2.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded, drawBoxes } from './_capability-panel-utils.js';

const REF = 'Xenova/owlv2-base-patch16-ensemble';
const DEFAULT_LABELS = 'a cat, a dog, a car, a traffic light, a person';

const COLORS = ['#2962ff', '#2ecc71', '#e74c3c', '#f39c12', '#9b59b6', '#1abc9c', '#e67e22', '#34495e'];

export default function ZeroShotDetectPanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [labelsCsv, setLabelsCsv] = useState(DEFAULT_LABELS);
    const [results, setResults] = useState([]);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const inputCanvasRef = useRef(null);
    const overlayCanvasRef = useRef(null);
    const fileRef = useRef(null);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setResults([]);
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending');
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

    async function runDetect() {
        if (!model) { setError('load the model first'); return; }
        const file = fileRef.current;
        if (!file) { setError('choose an image first'); return; }
        const labels = labelsCsv.split(',').map((s) => s.trim()).filter(Boolean);
        if (labels.length === 0) { setError('enter at least one label'); return; }
        setStatus('running'); setError(''); setResults([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const r = await model.detect(image, labels, {});
            setResults(r);
            setRunMs(performance.now() - t0);
            const overlay = overlayCanvasRef.current;
            overlay.width = inputCanvasRef.current.width;
            overlay.height = inputCanvasRef.current.height;
            overlay.getContext('2d').drawImage(inputCanvasRef.current, 0, 0);
            const labelColor = {};
            labels.forEach((l, i) => { labelColor[l] = COLORS[i % COLORS.length]; });
            drawBoxes(overlay, r.map((d) => ({ bbox: d.bbox, label: d.label, score: d.score, color: labelColor[d.label] })));
            setStatus('idle');
        } catch (e) { setError(`detect failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Zero-shot object detection (OWLv2)</h2>
            <p className="label">
                <code>tegmentum:ai/zero-shot-detect#detect</code> — "find any object named by a text prompt".
                No pre-trained class vocabulary.  Shipped under third-batch Item T2.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load OWLv2')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Candidate labels (comma-separated)</label>
                <input type="text" value={labelsCsv} onChange={(e) => setLabelsCsv(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" onChange={handleFile} />
                <button onClick={runDetect} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Detecting…' : 'Detect'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms · {results.length} hits</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <div className="label">Input</div>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
                <div>
                    <div className="label">Detections</div>
                    <canvas ref={overlayCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
            </div>
        </div>
    );
}
