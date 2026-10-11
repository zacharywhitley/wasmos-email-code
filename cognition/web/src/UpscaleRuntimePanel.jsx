// Super-resolution panel — closes new-capabilities Item S2.

import React, { useRef, useState } from 'react';
import { cognition } from './runtime/cognition.js';
import { inferImageFormat, drawEncoded, drawRgb } from './_capability-panel-utils.js';

const REF = 'Xenova/swin2sr-classical-sr-x2-64';

export default function UpscaleRuntimePanel() {
    const [status, setStatus] = useState('idle');
    const [progress, setProgress] = useState('');
    const [model, setModel] = useState(null);
    const [runMs, setRunMs] = useState(null);
    const [error, setError] = useState('');
    const [tileSize, setTileSize] = useState(64);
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

    async function runUpscale() {
        if (!model) { setError('load the model first'); return; }
        const file = fileRef.current;
        if (!file) { setError('choose an image first'); return; }
        setStatus('running'); setError(''); setRunMs(null);
        const t0 = performance.now();
        try {
            const bytes = new Uint8Array(await file.arrayBuffer());
            const image = { data: bytes, format: inferImageFormat(file) };
            const r = await model.upscale(image, { tileSize: Number(tileSize) });
            setRunMs(performance.now() - t0);
            drawRgb(outCanvasRef.current, r.width, r.height, r.data);
            setStatus('idle');
        } catch (e) {
            setError(`upscale failed: ${e.message ?? e}`); setStatus('error');
        }
    }

    return (
        <div className="panel">
            <h2>Super-resolution (SwinIR Swin2SR x2)</h2>
            <p className="label">
                <code>tegmentum:ai/upscale#upscale</code> — tiled convolutional upscaler with Hann-window
                feathering.  Shipped under new-capabilities Item S2.
            </p>
            <div className="row inline">
                <button onClick={loadModel} disabled={status === 'loading'}>
                    {status === 'loading' ? 'Loading…' : (model ? 'Reload' : 'Load Swin2SR x2')}
                </button>
                <span className="label">{progress}</span>
            </div>
            <div className="row inline">
                <input type="file" accept="image/*" onChange={handleFile} />
                <label>Tile size <input type="number" min="32" max="256" value={tileSize}
                    onChange={(e) => setTileSize(e.target.value)} style={{ width: '5rem' }} /></label>
                <button onClick={runUpscale} disabled={!model || status === 'running'}>
                    {status === 'running' ? 'Upscaling…' : 'Upscale 2×'}
                </button>
                {runMs != null && <span className="label">· {runMs.toFixed(0)} ms</span>}
            </div>
            {error && <div className="row" style={{ color: '#c42b2b' }}>{error}</div>}
            <div className="row" style={{ display: 'flex', gap: '1rem', flexWrap: 'wrap' }}>
                <div>
                    <div className="label">Input</div>
                    <canvas ref={inputCanvasRef} style={{ maxWidth: '240px', border: '1px solid #ccc' }} />
                </div>
                <div>
                    <div className="label">Upscaled 2×</div>
                    <canvas ref={outCanvasRef} style={{ maxWidth: '480px', border: '1px solid #ccc' }} />
                </div>
            </div>
        </div>
    );
}
