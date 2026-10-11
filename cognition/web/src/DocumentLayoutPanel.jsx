// Document layout panel — closes third-batch Item T3.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded, drawBoxes } from './_capability-panel-utils.js';

const REF = 'Xenova/layoutlmv3-base';

const KIND_COLORS = {
    title:         '#e74c3c',
    paragraph:     '#2962ff',
    list:          '#9b59b6',
    table:         '#f39c12',
    figure:        '#2ecc71',
    signature:     '#8e44ad',
    'page-header': '#7f8c8d',
    'page-footer': '#95a5a6',
    other:         '#34495e',
};

export default function DocumentLayoutPanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [layout, setLayout] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const inputCanvasRef = useRef(null);
    const overlayCanvasRef = useRef(null);
    const fileRef = useRef(null);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setLayout(null);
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
        } catch (err) { setError(`image load failed: ${err.message ?? err}`); }
    }

    async function runAnalyze() {
        if (!model) { setError('load the model first'); return; }
        const file = fileRef.current;
        if (!file) { setError('choose a page image first'); return; }
        setStatus('running'); setError(''); setLayout(null); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const r = await model.analyze(image);
            setLayout(r);
            setRunMs(performance.now() - t0);
            const overlay = overlayCanvasRef.current;
            overlay.width = inputCanvasRef.current.width;
            overlay.height = inputCanvasRef.current.height;
            overlay.getContext('2d').drawImage(inputCanvasRef.current, 0, 0);
            drawBoxes(overlay, r.elements.map((e) => ({
                bbox: e.bbox,
                label: e.kind,
                score: e.confidence,
                color: KIND_COLORS[e.kind] ?? '#333',
            })));
            setStatus('idle');
        } catch (e) { setError(`analyze failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Document layout (LayoutLMv3-base)</h2>
            <p className="label">
                <code>tegmentum:ai/document-layout#analyze</code> — classifies page regions into
                title / paragraph / table / figure / etc.  Shipped under third-batch Item T3.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load LayoutLMv3')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" onChange={handleFile} />
                <button onClick={runAnalyze} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Analyzing…' : 'Analyze layout'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <div className="label">Page</div>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
                <div>
                    <div className="label">Layout overlay</div>
                    <canvas ref={overlayCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
                {layout && (
                    <div style={{ flex: 1, minWidth: '200px' }}>
                        <div className="label">Elements ({layout.elements.length})</div>
                        <ul style={{ margin: 0, paddingLeft: '1.2rem' }}>
                            {layout.elements.map((e, i) => (
                                <li key={i} style={{ fontFamily: 'monospace', fontSize: '0.85em' }}>
                                    <span style={{ color: KIND_COLORS[e.kind] ?? '#333', fontWeight: 'bold' }}>{e.kind}</span>
                                    {' '}· {(e.confidence * 100).toFixed(1)}%
                                </li>
                            ))}
                        </ul>
                    </div>
                )}
            </div>
        </div>
    );
}
