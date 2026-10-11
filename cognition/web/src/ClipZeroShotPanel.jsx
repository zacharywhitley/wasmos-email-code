// CLIP zero-shot image classify panel — closes new-capabilities Item S3.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded } from './_capability-panel-utils.js';

const REF = 'Xenova/clip-vit-base-patch32';
const DEFAULT_LABELS = 'a cat, a dog, a car, a bird, a laptop, a plant, food, a person, a landscape';

export default function ClipZeroShotPanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [labelsCsv, setLabelsCsv] = useState(DEFAULT_LABELS);
    const [scores, setScores] = useState([]);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const inputCanvasRef = useRef(null);
    const fileRef = useRef(null);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setScores([]);
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending — invocation will error');
            setStatus('idle');
        } catch (e) {
            setError(`load failed: ${e.message ?? e}`); setStatus('error');
        }
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        fileRef.current = file;
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            await drawEncoded(inputCanvasRef.current, bytes);
        } catch (err) { setError(`image load failed: ${err.message ?? err}`); }
    }

    async function runClassify() {
        if (!model) { setError('load the model first'); return; }
        const file = fileRef.current;
        if (!file) { setError('choose an image first'); return; }
        const labels = labelsCsv.split(',').map((s) => s.trim()).filter(Boolean);
        if (labels.length === 0) { setError('enter at least one label'); return; }
        setStatus('running'); setError(''); setScores([]); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const r = await model.classify(image, labels, {});
            setScores(r);
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) {
            setError(`classify failed: ${e.message ?? e}`); setStatus('error');
        }
    }

    const maxScore = scores.reduce((m, s) => Math.max(m, s.score), 0);

    return (
        <div className="panel">
            <h2>CLIP zero-shot classify (ViT-B/32)</h2>
            <p className="label">
                <code>tegmentum:ai/zero-shot-image-classify#classify</code> — image + candidate labels in,
                softmax over cosine similarities out.  Shipped under new-capabilities Item S3.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load CLIP ViT-B/32')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row">
                <label className="label" style={{ display: 'block' }}>Candidate labels (comma-separated)</label>
                <textarea rows={2} value={labelsCsv} onChange={(e) => setLabelsCsv(e.target.value)} style={{ width: '100%' }} />
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" onChange={handleFile} />
                <button onClick={runClassify} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Classifying…' : 'Classify'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <div className="label">Input</div>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
                {scores.length > 0 && (
                    <div style={{ flex: 1, minWidth: '200px' }}>
                        <div className="label">Scores</div>
                        {scores.map((s, i) => (
                            <div key={i} style={{ display: 'flex', alignItems: 'center', gap: '0.5rem', marginBottom: '2px' }}>
                                <span style={{ width: '10rem', fontFamily: 'monospace', fontSize: '0.85em' }}>{s.label}</span>
                                <div style={{ flex: 1, background: '#f0f0f0', height: '12px' }}>
                                    <div style={{ width: `${(s.score / Math.max(0.001, maxScore)) * 100}%`, background: '#2962ff', height: '100%' }} />
                                </div>
                                <span style={{ fontFamily: 'monospace', fontSize: '0.85em', width: '4rem', textAlign: 'right' }}>
                                    {(s.score * 100).toFixed(1)}%
                                </span>
                            </div>
                        ))}
                    </div>
                )}
            </div>
        </div>
    );
}
