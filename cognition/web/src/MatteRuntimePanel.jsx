// Background removal panel — closes new-capabilities Item S1.
// Image upload → cognition.load({ref: 'briaai/RMBG-1.4'}) →
// model.extractForeground(image, options) → RGBA matte image rendered
// on a checkerboard preview.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded, drawRgbaOnCheckerboard } from './_capability-panel-utils.js';

const REF = 'briaai/RMBG-1.4';

export default function MatteRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [hardMask, setHardMask] = useState(false);
    const inputCanvasRef = useRef(null);
    const outCanvasRef = useRef(null);
    const fileRef = useRef(null);

    async function loadModel() {
        setError(''); setStatus('loading'); setModel(null);
        try {
            const m = await cognition.load({
                ref: REF,
                onProgress: (p) => setProgress(`${p.phase}${p.path ? ` · ${p.path.split('/').pop()}` : ''}`),
            });
            setModel(m);
            setProgress(m.composedOk ? 'ready' : 'composed artifact pending — invocation will error');
            setStatus('idle');
        } catch (e) {
            setError(`load failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    async function handleFile(e) {
        const file = e.target.files?.[0];
        if (!file) return;
        fileRef.current = file;
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            await drawEncoded(inputCanvasRef.current, bytes);
        } catch (err) {
            setError(`image load failed: ${err.message ?? err}`);
        }
    }

    async function runMatte() {
        if (!model) { setError('load the model first'); return; }
        const file = fileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const m = await model.extractForeground(image, { hardMask, backgroundRgb: undefined });
            setRunMs(performance.now() - t0);
            drawRgbaOnCheckerboard(outCanvasRef.current, m.width, m.height, m.data);
            setStatus('idle');
        } catch (e) {
            setError(`extract failed: ${e.message ?? e}`);
            setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Background removal (BRIA RMBG-1.4)</h2>
            <p className="label">
                <code>tegmentum:ai/matte#extract-foreground</code> — 1024×1024 sigmoid
                foreground mask composited onto the input RGB.  Shipped under new-capabilities Item S1
                (<code>docs/new-capabilities-plan-2026-10-04.md</code>).  Composed artifact pending
                browser-side compose pass; invocation surfaces a <code>composed-artifact-pending</code> error
                until that lands.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load RMBG-1.4')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" onChange={handleFile} />
                <label><input type="checkbox" checked={hardMask} onChange={(e) => setHardMask(e.target.checked)} /> Hard mask</label>
                <button onClick={runMatte} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Extracting…' : 'Extract foreground'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <div className="label">Input</div>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
                <div>
                    <div className="label">Foreground on checkerboard</div>
                    <canvas ref={outCanvasRef} style={{ maxWidth: '320px', border: '1px solid #ccc' }} />
                </div>
            </div>
        </div>
    );
}
