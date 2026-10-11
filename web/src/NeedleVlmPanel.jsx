// Needle VLM (Cactus) — image → caption via host:cactus-engine.
// Lane blocked on kernel port at ~/git/cactus-wasm/wasip2-port.
// See docs/cactus-engine-port-plan-2026-10-09.md §W7.c.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded } from './_capability-panel-utils.js';

const REF = 'cognition://needle-vlm/needle3';

export default function NeedleVlmPanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [maxLength, setMaxLength] = useState(80);
    const [output, setOutput] = useState('');
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const inputCanvasRef = useRef(null);
    const fileRef = useRef(null);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null); setOutput('');
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending — kernel port in progress');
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

    async function runDescribe() {
        if (!model) { setError('load the model first'); return; }
        const file = fileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setOutput(''); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const r = await model.describe(image, { maxLength: Number(maxLength) });
            setOutput(typeof r === 'string' ? r : (r?.text ?? JSON.stringify(r)));
            setRunMs(performance.now() - t0);
            setStatus('idle');
        } catch (e) { setError(`describe failed: ${e.message ?? e}`); setStatus('error'); }
    }

    return (
        <div className="panel">
            <h2>Needle VLM (Cactus · image → caption)</h2>
            <p className="label">
                <code>tegmentum:ai/caption#describe</code> via Needle 3's VLM path (image attach
                + text generate).  Routes through <code>host:cactus-engine</code> — awaits the
                kernel port completion at <code>~/git/cactus-wasm/wasip2-port</code>.  See
                <code> docs/cactus-engine-port-plan-2026-10-09.md</code> §W7.c.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load Needle 3 VLM')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" onChange={handleFile} />
                <label>Max length <input type="number" min="20" max="200" value={maxLength}
                    onChange={(e) => setMaxLength(e.target.value)} style={{ width: '5rem' }} /></label>
                <button onClick={runDescribe} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Describing…' : 'Describe'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <div className="label">Input</div>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
                {output && (
                    <div style={{ flex: 1, minWidth: '200px' }}>
                        <div className="label">Caption</div>
                        <blockquote style={{ margin: 0, padding: '0.75rem', background: '#f6f6f6', borderLeft: '3px solid #2962ff' }}>
                            {output}
                        </blockquote>
                    </div>
                )}
            </div>
        </div>
    );
}
